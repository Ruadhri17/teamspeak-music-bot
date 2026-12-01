//! `youtube` source: `yt-dlp` as a process (separate arguments, `--` before the phrase).

use std::{
    borrow::Cow,
    io::{self, Read},
    num::NonZeroUsize,
    ops::RangeInclusive,
    process::{Child, ChildStdout, ExitStatus, Stdio},
    str::FromStr,
    sync::mpsc::{self as sync_mpsc, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::Duration,
};

use rustix::process::Signal;
use serde::Deserialize;
use tokio::process::Command;
use tracing::{debug, warn};
use url::Url;

use crate::{
    audio::{AudioInput, read_tail_with},
    config::YoutubeConfig,
    process::{self, Stopper, TermOnDrop},
    secrets::Proxy,
    sources::{Found, Location, Playlist, QueryType, SearchKind, TrackRef, cookies::CookieCopy},
};

const YT_VIDEO_URL: &str = "https://www.youtube.com/watch?v=";
const YT_PLAYLIST_URL: &str = "https://www.youtube.com/playlist?list=";
const YT_SEARCH_URL: &str = "https://www.youtube.com/results";
/// The `sp` of a YouTube search that finds only playlists.
const YT_PLAYLISTS_FILTER: &str = "EgIQAw==";
const YTM_SEARCH_URL: &str = "https://music.youtube.com/search";
const YTM_BROWSE_URL: &str = "https://music.youtube.com/browse/";
/// How many results of an album or playlist search are read, the first usable one wins.
const SEARCH_RESULTS: NonZeroUsize = NonZeroUsize::new(5).expect("not zero");
/// The start of the ID of an album on YouTube Music, it opens as the album's playlist.
const ALBUM_BROWSE_ID: &str = "MPREb_";
/// The start of the ID of the playlist YouTube makes for an album. Its entries are the
/// tracks, each from the channel of its artist.
const ALBUM_PLAYLIST_ID: &str = "OLAK5uy_";
/// The start of the ID of a mix, a playlist YouTube makes for each viewer.
const MIX_ID: &str = "RD";
/// What YouTube puts before the name in the title of an album playlist.
const ALBUM_TITLE_PREFIXES: [&str; 3] = ["Album - ", "EP - ", "Single - "];
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// The first with the preferred clients, the rest with the `yt-dlp` defaults.
const OPEN_ATTEMPTS: u32 = 3;
/// Seconds `yt-dlp` waits for a silent connection while streaming before it gives up,
/// so a stalled stream ends (and is retried or fails) instead of playing silence forever.
const STREAM_SOCKET_TIMEOUT: &str = "20";
/// How long one attempt may take to send its first byte. The socket timeout covers one
/// request, not the whole run: `yt-dlp` retries on its own and can wait for minutes.
/// Opening takes up to about 20 s on a small VPS, so this leaves room.
const START_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(60)
};

/// Never contains the rejected text, the message may go to the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid YouTube id")]
pub struct InvalidId;

/// Always 11 characters of `[A-Za-z0-9_-]`, checked when created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoId(String);

impl FromStr for VideoId {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        is_id(s, 11..=11)
            .then(|| Self(s.to_owned()))
            .ok_or(InvalidId)
    }
}

/// `len` characters of [A-Za-z0-9_-], what YouTube puts in its IDs.
fn is_id(s: &str, len: RangeInclusive<usize>) -> bool {
    len.contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl VideoId {
    pub fn url(&self) -> String {
        format!("{YT_VIDEO_URL}{}", self.0)
    }
}

/// 2 to 64 characters of [A-Za-z0-9_-], checked when created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistId(String);

impl FromStr for PlaylistId {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        is_id(s, 2..=64)
            .then(|| Self(s.to_owned()))
            .ok_or(InvalidId)
    }
}

impl PlaylistId {
    pub fn url(&self) -> String {
        format!("{YT_PLAYLIST_URL}{}", self.0)
    }
}

/// What a YouTube link points to. Only used while resolving `!song add`.
#[derive(Debug, PartialEq, Eq)]
pub enum YoutubeLink {
    Video(VideoId),
    Playlist(PlaylistId),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not a YouTube link")]
    NotYoutube,
    #[error("this YouTube link does not point to a video")]
    NoVideo,
    #[error("this YouTube link does not point to a playlist")]
    NoPlaylist,
    #[error("YouTube mixes are not supported, add a single video or a playlist")]
    MixNotSupported,
    #[error(transparent)]
    InvalidId(#[from] InvalidId),
}

/// Hosts that `sources/mod.rs` sends here. Compared exactly, a lookalike host never passes.
pub const HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

/// The value of `key` in the query of `url`, decoded.
fn query_value<'a>(url: &'a Url, key: &str) -> Option<Cow<'a, str>> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// A link with both a video and a playlist (`watch?v=..&list=..`) gives the video,
/// a whole playlist is only added on purpose.
pub fn parse_link(url: &Url) -> Result<YoutubeLink, LinkError> {
    let host = url.host_str().unwrap_or_default();
    if !HOSTS.contains(&host) {
        return Err(LinkError::NotYoutube);
    }
    let mut segments = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty());

    let id: Cow<'_, str> = match (host, segments.next(), segments.next()) {
        ("youtu.be", Some(id), _) => Cow::Borrowed(id),
        (_, Some("watch"), _) => query_value(url, "v").ok_or(LinkError::NoVideo)?,
        (_, Some("shorts" | "embed" | "live"), Some(id)) => Cow::Borrowed(id),
        (_, Some("playlist"), _) => {
            let id = query_value(url, "list").ok_or(LinkError::NoPlaylist)?;
            if id.starts_with(MIX_ID) {
                return Err(LinkError::MixNotSupported);
            }
            return Ok(YoutubeLink::Playlist(id.parse()?));
        }
        _ => return Err(LinkError::NoVideo),
    };
    Ok(YoutubeLink::Video(id.parse()?))
}

/// Messages go to the chat, so they never contain `yt-dlp` output or paths.
/// Details stay in `source()` and `stderr` for the log.
#[derive(Debug, thiserror::Error)]
pub enum YoutubeError {
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error(transparent)]
    InvalidId(#[from] InvalidId),
    #[error("yt-dlp could not be started")]
    Spawn(#[source] std::io::Error),
    #[error("YouTube did not answer in time")]
    Timeout,
    #[error("YouTube lookup failed")]
    Failed { status: ExitStatus, stderr: String },
    #[error("YouTube lookup failed")]
    Json(#[source] serde_json::Error),
    #[error("nothing found on YouTube")]
    NoResults,
    /// Needs a signed-in account with a confirmed age, no client helps without one.
    #[error("this video is age-restricted")]
    AgeRestricted,
    /// `yt-dlp` hands live streams to ffmpeg, which takes only an `http://` proxy.
    #[error("live streams cannot play through the proxy")]
    LiveThroughProxy,
    /// A scheduled live stream or premiere, it has no audio until it starts.
    #[error("this stream or premiere has not started yet")]
    Upcoming,
}

/// Finds the track, the album or the playlist, first with `player_clients`, then with the
/// `yt-dlp` defaults if that fails. A playlist or an album gives at most
/// `max_playlist_len` tracks. `kind` matters only for a phrase, a link says what it is.
pub async fn resolve(
    config: &YoutubeConfig,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
) -> Result<Found, YoutubeError> {
    match resolve_with(config, query, kind, max_playlist_len, Clients::Preferred).await {
        Err(YoutubeError::Failed { .. }) if !config.player_clients.is_empty() => {
            warn!("yt-dlp lookup failed with the preferred clients, retrying with its defaults");
            resolve_with(config, query, kind, max_playlist_len, Clients::Default).await
        }
        result => result,
    }
}

/// One lookup with the given clients, no retry. For `yt-check`, which tests each path on its own.
/// An album or a playlist phrase takes two `yt-dlp` runs: the search, then the list it found.
pub async fn resolve_with(
    config: &YoutubeConfig,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
    clients: Clients,
) -> Result<Found, YoutubeError> {
    let (target, limit) = match (query, kind) {
        (QueryType::Link(url), _) => match parse_link(url)? {
            YoutubeLink::Video(video_id) => (video_id.url(), None),
            YoutubeLink::Playlist(playlist_id) => (playlist_id.url(), Some(max_playlist_len)),
        },
        (QueryType::Phrase(phrase), SearchKind::Track) => (format!("ytsearch1:{phrase}"), None),
        (QueryType::Phrase(phrase), SearchKind::Album) => {
            let found = search_list(config, phrase, ListSearch::Album, clients).await?;
            (found, Some(max_playlist_len))
        }
        (QueryType::Phrase(phrase), SearchKind::Playlist) => {
            let found = search_list(config, phrase, ListSearch::Playlist, clients).await?;
            (found, Some(max_playlist_len))
        }
    };
    let json = lookup(config, &target, limit, clients).await?;
    let live = match &config.proxy {
        Some(proxy) if !proxy.reaches_ffmpeg() => Live::Refused,
        _ => Live::Allowed,
    };
    let mut found = parse(&json, live)?;
    // Only a list has a limit, and it keeps its playlist even with one video.
    if limit.is_none() {
        found.playlist = None;
        found.tracks.truncate(1);
    }
    Ok(found)
}

/// What `search_list` looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListSearch {
    Album,
    Playlist,
}

/// The URL of the first album or playlist a search for `phrase` finds. Mixes are skipped,
/// see `LinkError::MixNotSupported`.
async fn search_list(
    config: &YoutubeConfig,
    phrase: &str,
    kind: ListSearch,
    clients: Clients,
) -> Result<String, YoutubeError> {
    let search = search_url(phrase, kind);
    let json = lookup(config, search.as_str(), Some(SEARCH_RESULTS), clients).await?;
    let results: SearchResults = serde_json::from_slice(&json).map_err(YoutubeError::Json)?;
    results
        .entries
        .iter()
        .find_map(|result| list_url(&result.id, kind))
        .ok_or(YoutubeError::NoResults)
}

/// A YouTube search for playlists, or a YouTube Music search for albums.
fn search_url(phrase: &str, kind: ListSearch) -> Url {
    match kind {
        ListSearch::Album => {
            let mut url = Url::parse_with_params(YTM_SEARCH_URL, [("q", phrase)])
                .expect("a valid constant URL");
            url.set_fragment(Some("albums"));
            url
        }
        ListSearch::Playlist => Url::parse_with_params(
            YT_SEARCH_URL,
            [("search_query", phrase), ("sp", YT_PLAYLISTS_FILTER)],
        )
        .expect("a valid constant URL"),
    }
}

/// The URL to open for the ID of a search result, `None` for an ID of another kind. The ID
/// is checked like any other, the output of `yt-dlp` is not trusted.
fn list_url(id: &str, kind: ListSearch) -> Option<String> {
    match kind {
        ListSearch::Album => (id.starts_with(ALBUM_BROWSE_ID) && is_id(id, 2..=64))
            .then(|| format!("{YTM_BROWSE_URL}{id}")),
        ListSearch::Playlist if id.starts_with(MIX_ID) => None,
        ListSearch::Playlist => id.parse::<PlaylistId>().ok().map(|id| id.url()),
    }
}

/// The name of an album from the title of its playlist.
fn album_name(title: &str) -> &str {
    ALBUM_TITLE_PREFIXES
        .iter()
        .find_map(|prefix| title.strip_prefix(prefix))
        .unwrap_or(title)
}

/// One `yt-dlp` run that prints JSON about `target`, a playlist cut to `limit` entries.
async fn lookup(
    config: &YoutubeConfig,
    target: &str,
    limit: Option<NonZeroUsize>,
    clients: Clients,
) -> Result<Vec<u8>, YoutubeError> {
    let YtDlp {
        command: mut cmd,
        cookies: _cookies,
    } = yt_dlp_command(config, clients);
    // Private and deleted videos are left out of playlists instead of listed under a placeholder.
    cmd.args(["--flat-playlist", "--dump-single-json"])
        .args(["--compat-options", "no-youtube-unavailable-videos"]);
    if let Some(limit) = limit {
        cmd.arg("--playlist-items").arg(format!("1:{limit}"));
    }
    cmd.arg("--")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Stopped when the lookup is dropped: on timeout or when its task is aborted.
    let mut child = TermOnDrop::new(Command::from(cmd).spawn().map_err(YoutubeError::Spawn)?);

    let output = tokio::time::timeout(LOOKUP_TIMEOUT, child.output())
        .await
        .map_err(|_| YoutubeError::Timeout)?
        .map_err(YoutubeError::Spawn)?;

    if !output.status.success() {
        let stderr = redact(
            config.proxy.as_ref(),
            String::from_utf8_lossy(&output.stderr).trim(),
        );
        // A recognised reason is in the error itself, the full output only helps with debugging.
        if let Some(known) = recognised(&stderr) {
            debug!("yt-dlp lookup failed with {}: {stderr}", output.status);
            return Err(known);
        }
        warn!("yt-dlp lookup failed with {}: {stderr}", output.status);
        return Err(YoutubeError::Failed {
            status: output.status,
            stderr,
        });
    }
    Ok(output.stdout)
}

/// The error output of `yt-dlp` as it may go to the log, without the proxy's password.
fn redact(proxy: Option<&Proxy>, stderr: &str) -> String {
    match proxy {
        Some(proxy) => proxy.redact(stderr),
        None => stderr.to_owned(),
    }
}

/// A reason in the error output of a lookup that the chat can be told as it is.
fn recognised(stderr: &str) -> Option<YoutubeError> {
    if is_age_restricted(stderr) {
        Some(YoutubeError::AgeRestricted)
    } else if is_upcoming(stderr) {
        Some(YoutubeError::Upcoming)
    } else {
        None
    }
}

/// The reasons YouTube gives for a single video that has not started, `yt-dlp` passes
/// them on as an error. The entries of a playlist say it in `live_status` instead.
fn is_upcoming(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    [
        "live event will begin",
        "premieres in",
        "premiere will begin",
    ]
    .iter()
    .any(|reason| stderr.contains(reason))
}

/// The reasons `yt-dlp` gives for an age gate, the same ones it looks for itself (`_is_agegated`).
fn is_age_restricted(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    ["confirm your age", "age-restricted", "age-verification"]
        .iter()
        .any(|reason| stderr.contains(reason))
}

/// Which YouTube clients a `yt-dlp` run may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clients {
    /// `player_clients` from the config, or the defaults when that is empty.
    Preferred,
    /// Whatever `yt-dlp` chooses, it follows YouTube changes with each release.
    Default,
}

/// Where `yt-dlp` looks for a proxy (`urllib.request.getproxies`), `all` covers every
/// scheme, the other two win over an inherited value for their scheme.
const PROXY_VARIABLES: [&str; 3] = ["all_proxy", "https_proxy", "http_proxy"];

/// A `yt-dlp` run before it starts.
pub(super) struct YtDlp {
    /// `std` command, `lookup` turns it into a tokio one.
    pub(super) command: std::process::Command,
    /// Keep it until the process has exited, dropping it removes the file.
    cookies: Option<CookieCopy>,
}

/// Options shared by every `yt-dlp` run. Callers add their own options, then `--` and the target.
pub(super) fn yt_dlp_command(config: &YoutubeConfig, clients: Clients) -> YtDlp {
    let mut command = std::process::Command::new(&config.yt_dlp_path);
    // Lookups and streams alike, `yt-dlp` and its `deno` run behind the audio clock.
    process::lower_priority(&mut command);
    command.args(["--ignore-config", "--no-warnings"]);
    let preferred = clients == Clients::Preferred && !config.player_clients.is_empty();
    if preferred {
        command.arg("--extractor-args").arg(format!(
            "youtube:player_client={}",
            config.player_clients.join(",")
        ));
    }
    // The preferred clients (`visionos`) do not take cookies, so the account is used only
    // when the `yt-dlp` defaults are.
    let cookies = config
        .cookies_file
        .as_deref()
        .filter(|_| !preferred)
        .and_then(|path| match CookieCopy::new(path) {
            Ok(cookies) => Some(cookies),
            Err(err) => {
                warn!(
                    "{:#}, yt-dlp runs without cookies",
                    anyhow::Error::from(err)
                );
                None
            }
        });
    if let Some(cookies) = &cookies {
        command.arg("--cookies").arg(cookies.path());
    }
    if let Some(proxy) = &config.proxy {
        // Through the environment, not `--proxy`: the URL may carry a password, and the
        // arguments of a process are visible to every user (`ps`), its environment only to
        // the bot's user. The lowercase names win over inherited uppercase ones, and a
        // `no_proxy` could let YouTube past the proxy.
        for name in PROXY_VARIABLES {
            command.env(name, proxy.expose());
        }
        command.env_remove("no_proxy").env_remove("NO_PROXY");
        // `yt-dlp` downloads itself, through the proxy, instead of handing a format to
        // ffmpeg. It still hands live streams to ffmpeg, see `Proxy::reaches_ffmpeg`.
        command.args(["--downloader", "native"]);
        if !proxy.reaches_ffmpeg() {
            // The lookup refuses live streams already, this stops a stream that went live
            // since then before anything connects.
            command.args(["--match-filters", "!is_live"]);
        }
    }
    YtDlp { command, cookies }
}

/// The two shapes of `yt-dlp --flat-playlist --dump-single-json`, told apart by `_type`.
/// Any other `_type` is a `Json` error, an unknown shape is never guessed.
#[derive(Deserialize)]
#[serde(tag = "_type", rename_all = "lowercase")]
enum Output {
    /// A link to a single video.
    Video(Entry),
    /// A playlist, or a `ytsearch1:` search that is empty when nothing was found.
    Playlist {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        title: Option<String>,
        /// The whole playlist, `entries` holds at most the requested part of it.
        #[serde(default)]
        playlist_count: Option<usize>,
        entries: Vec<Entry>,
    },
}

/// Only the fields the bot needs, `yt-dlp` sends hundreds more.
#[derive(Deserialize)]
struct Entry {
    id: String,
    title: String,
    /// Also in the entries of a playlist, `None` there for most videos.
    #[serde(default)]
    live_status: Option<LiveStatus>,
    /// The name of the track, for music YouTube knows as such. Only for a single video,
    /// the entries of a playlist or a search do not have it.
    #[serde(default)]
    track: Option<String>,
    /// The performers of `track`.
    #[serde(default)]
    artists: Option<Vec<String>>,
    #[serde(default)]
    channel: Option<String>,
}

/// The results of an album or playlist search, see `search_list`.
#[derive(Deserialize)]
struct SearchResults {
    #[serde(default)]
    entries: Vec<SearchResult>,
}

#[derive(Deserialize)]
struct SearchResult {
    id: String,
}

/// Where the entries of a playlist come from, see `Entry::into_track`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    /// A video, a search, or a playlist anyone made.
    Other,
    /// The playlist YouTube makes for an album.
    Album,
}

/// `live_status` of `yt-dlp`, only the values the bot acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LiveStatus {
    /// A stream that runs now.
    IsLive,
    /// A scheduled stream or premiere that has not started.
    IsUpcoming,
    /// `not_live`, `was_live`, `post_live` and any later value.
    #[serde(other)]
    Other,
}

/// Whether live streams may be found, see `Proxy::reaches_ffmpeg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Live {
    Allowed,
    Refused,
}

impl Entry {
    /// Why the entry cannot be played, `None` when it can.
    fn refusal(&self, live: Live) -> Option<YoutubeError> {
        match self.live_status? {
            LiveStatus::IsUpcoming => Some(YoutubeError::Upcoming),
            LiveStatus::IsLive if live == Live::Refused => Some(YoutubeError::LiveThroughProxy),
            LiveStatus::IsLive | LiveStatus::Other => None,
        }
    }

    /// The artist and the track when YouTube gives both, otherwise the whole title. The
    /// channel is the artist only in an album, elsewhere it may be a label or a lyrics
    /// channel.
    fn into_track(self, list: List) -> Result<TrackRef, InvalidId> {
        let Entry {
            id,
            title,
            track,
            artists,
            channel,
            ..
        } = self;
        let artist = artists
            .unwrap_or_default()
            .into_iter()
            .filter(|artist| !artist.trim().is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let (title, artist) = match track {
            Some(track) if !track.trim().is_empty() && !artist.is_empty() => (track, Some(artist)),
            _ if list == List::Album => {
                (title, channel.filter(|channel| !channel.trim().is_empty()))
            }
            _ => (title, None),
        };
        Ok(TrackRef {
            location: Location::Youtube(id.parse()?),
            title,
            artist,
        })
    }
}

/// `parse` with live streams allowed.
#[cfg(test)]
pub(super) fn parse_output(json: &[u8]) -> Result<Found, YoutubeError> {
    parse(json, Live::Allowed)
}

/// The id is checked again, the output of `yt-dlp` is not trusted.
/// A playlist shape always gives `playlist`, `resolve_with` drops it for a track search.
/// Streams that have not started, and with `Live::Refused` live streams, are left out of a
/// playlist and refused as a video. A playlist of only those gives the refusal of the first.
fn parse(json: &[u8], live: Live) -> Result<Found, YoutubeError> {
    let found = match serde_json::from_slice(json).map_err(YoutubeError::Json)? {
        Output::Video(entry) => match entry.refusal(live) {
            Some(refusal) => return Err(refusal),
            None => Found::track(entry.into_track(List::Other)?),
        },
        Output::Playlist {
            id,
            title,
            playlist_count,
            entries,
        } => {
            let list = match id {
                Some(id) if id.starts_with(ALBUM_PLAYLIST_ID) => List::Album,
                _ => List::Other,
            };
            let title = title.unwrap_or_default();
            let title = match list {
                List::Album => album_name(&title).to_owned(),
                List::Other => title,
            };
            let all = entries.len();
            let mut first_refusal = None;
            let mut tracks = Vec::with_capacity(all);
            for entry in entries {
                match entry.refusal(live) {
                    Some(refusal) => {
                        first_refusal.get_or_insert(refusal);
                    }
                    None => tracks.push(entry.into_track(list)?),
                }
            }
            if let Some(refusal) = first_refusal {
                if tracks.is_empty() {
                    return Err(refusal);
                }
                debug!(
                    "{} streams left out: not started yet, or live through a proxy",
                    all - tracks.len()
                );
            }
            Found {
                tracks,
                playlist: Some(Playlist {
                    title,
                    total: playlist_count,
                }),
            }
        }
    };
    if found.tracks.is_empty() {
        return Err(YoutubeError::NoResults);
    }
    Ok(found)
}

/// Starts `yt-dlp` writing the audio of `id` to its stdout, nothing is saved to disk.
///
/// `std::process`, not tokio: the audio side reads it with a plain `Read` on its own thread.
/// Starts with `player_clients`, retries with the `yt-dlp` defaults while no audio has come.
/// `stop` ends the processes at once and prevents retries.
pub fn open(
    config: &YoutubeConfig,
    id: &VideoId,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    start(config, id, Clients::Preferred, OPEN_ATTEMPTS, stop.clone())
}

/// One attempt with the given clients, no retry. For `yt-check`, which tests each path on its own.
pub fn open_with(
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    start(config, id, clients, 1, stop.clone())
}

/// Spawns the first `yt-dlp`, the reader spawns the rest, up to `attempts` in total.
fn start(
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    attempts: u32,
    stop: Stopper,
) -> Result<AudioInput, YoutubeError> {
    let stream = Stream {
        config: config.clone(),
        url: id.url(),
    };
    let running = stream.spawn(clients, &stop).map_err(YoutubeError::Spawn)?;
    Ok(AudioInput::Stream(Box::new(ChildReader {
        stream,
        attempt: 1,
        attempts,
        started: false,
        running,
        stop,
    })))
}

/// What is needed to start `yt-dlp` again for the same video.
struct Stream {
    config: YoutubeConfig,
    url: String,
}

impl Stream {
    /// WebM is preferred, it plays from a pipe, M4A may need to seek. Some videos have no
    /// audio-only format for a client (seen with `visionos` on videos for kids), then a
    /// format with video up to 360p, the decoder skips the video. Its AAC is close to
    /// the audio-only formats, a higher resolution would only cost bandwidth.
    /// The process is watched by `stop`: SIGTERM, so `yt-dlp` still cleans up after itself.
    fn spawn(&self, clients: Clients, stop: &Stopper) -> io::Result<Running> {
        let YtDlp {
            mut command,
            cookies,
        } = yt_dlp_command(&self.config, clients);
        let mut child = command
            .args([
                "--no-playlist",
                "--quiet",
                "--no-progress",
                "--socket-timeout",
                STREAM_SOCKET_TIMEOUT,
                "--format",
                "bestaudio[ext=webm]/bestaudio/best[height<=360]",
                "--output",
                "-",
            ])
            .arg("--")
            .arg(&self.url)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        stop.watch(&child, Signal::TERM);
        let first_byte = watch_start(&child);

        // Both are `Some`, they were set to `piped` above.
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        // Drained on a thread, a full stderr pipe would stop `yt-dlp`.
        let proxy = self.config.proxy.clone();
        // Each line is redacted before the tail is cut, a cut never leaves a part of a secret.
        let stderr =
            thread::spawn(move || read_tail_with(&mut stderr, |line| redact(proxy.as_ref(), line)));

        Ok(Running {
            child,
            stdout,
            stderr: Some(stderr),
            first_byte: Some(first_byte),
            _cookies: cookies,
        })
    }
}

/// The audio of a video, starting `yt-dlp` again while nothing has been read yet.
///
/// After the first byte ffmpeg already has the start of the file, a new process
/// would send it from the beginning again, so a later failure stays an error.
struct ChildReader {
    stream: Stream,
    /// Counts from 1, retries always use the `yt-dlp` defaults.
    attempt: u32,
    /// Attempts allowed in total, 1 means no retry.
    attempts: u32,
    started: bool,
    running: Running,
    /// A stopped playback signalled the process, its end is no failure and is not retried.
    stop: Stopper,
}

impl Read for ChildReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.running.stdout.read(buf)?;
            if buf.is_empty() {
                return Ok(0);
            }
            if n > 0 {
                self.started = true;
                // Dropping it tells the watchdog the stream started.
                self.running.first_byte = None;
                return Ok(n);
            }
            if self.stop.is_stopped() {
                return Ok(0);
            }
            match self.running.finish() {
                Ok(()) => return Ok(0),
                Err(failure)
                    if failure.can_retry() && !self.started && self.attempt < self.attempts =>
                {
                    self.attempt += 1;
                    warn!(
                        "yt-dlp gave no audio, retrying with its default clients ({}/{})",
                        self.attempt, self.attempts
                    );
                    // The old process has exited, replacing it reaps it in `Drop`.
                    self.running = self.stream.spawn(Clients::Default, &self.stop)?;
                }
                Err(failure) => return Err(failure.into()),
            }
        }
    }
}

/// Stops `child` when it has sent nothing after `START_TIMEOUT`: SIGTERM, then SIGKILL.
/// Its stdout then ends, and `ChildReader` retries like after any failure before the first
/// byte. Dropping the returned sender ends the watch.
fn watch_start(child: &Child) -> sync_mpsc::Sender<()> {
    let (first_byte, started) = sync_mpsc::channel::<()>();
    let attempt = Stopper::new();
    attempt.watch(child, Signal::TERM);
    thread::spawn(move || {
        if let Err(RecvTimeoutError::Timeout) = started.recv_timeout(START_TIMEOUT) {
            warn!(
                "yt-dlp sent no audio in {} s, stopping it",
                START_TIMEOUT.as_secs()
            );
            attempt.stop();
        }
    });
    first_byte
}

/// One running `yt-dlp`. Dropping it stops the process, see `process::stop`.
struct Running {
    child: Child,
    stdout: ChildStdout,
    /// Taken when the process ends, so the tail is logged once.
    stderr: Option<JoinHandle<String>>,
    /// Dropped at the first byte or with the process, which ends its `watch_start`.
    first_byte: Option<sync_mpsc::Sender<()>>,
    /// Fields drop after `drop` has stopped the process, so it never loses its cookies.
    _cookies: Option<CookieCopy>,
}

impl Running {
    /// A stream that ends because `yt-dlp` failed is an error, not the end of the track.
    fn finish(&mut self) -> Result<(), Failure> {
        let status = self.child.wait().map_err(Failure::Wait)?;
        if status.success() {
            return Ok(());
        }
        // Taken once, a second call after the failure only sees the exit status.
        let tail = self
            .stderr
            .take()
            .map(|stderr| stderr.join().unwrap_or_default())
            .unwrap_or_default();
        // The player logs the failure with the title, the output is only needed when
        // the reason is not recognised.
        if is_age_restricted(&tail) {
            debug!("yt-dlp failed with {status}: {tail}");
            Err(Failure::AgeRestricted)
        } else {
            warn!("yt-dlp failed with {status}: {tail}");
            Err(Failure::Exit(status))
        }
    }
}

/// Why a `yt-dlp` stream ended with an error.
enum Failure {
    Wait(io::Error),
    /// Another client does not help, so it is not retried.
    AgeRestricted,
    Exit(ExitStatus),
}

impl Failure {
    fn can_retry(&self) -> bool {
        matches!(self, Failure::Exit(_))
    }
}

/// The decoder only takes `io::Error`, the message is kept for the log.
impl From<Failure> for io::Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Wait(err) => err,
            Failure::AgeRestricted => io::Error::other(YoutubeError::AgeRestricted),
            Failure::Exit(status) => io::Error::other(format!("yt-dlp exited with {status}")),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Stops `yt-dlp` if the track was skipped and reaps it to avoid a zombie process.
        process::stop(&mut self.child);
    }
}
