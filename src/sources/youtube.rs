//! `youtube` source: videos, playlists, YouTube Music albums and searches, through
//! `yt-dlp` (see `yt_dlp`), with the preferred clients, cookies and the proxy.

use std::{
    borrow::Cow, io, num::NonZeroUsize, ops::RangeInclusive, path::Path, process::ExitStatus,
    str::FromStr,
};

use serde::Deserialize;
use tracing::{debug, warn};
use url::Url;

use super::yt_dlp::{self, LOOKUP, RunError, StreamSpec, YtDlp, length};
use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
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
/// The first with the preferred clients, the rest with the `yt-dlp` defaults.
const OPEN_ATTEMPTS: u32 = 3;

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
    yt_dlp: &Path,
    config: &YoutubeConfig,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
) -> Result<Found, YoutubeError> {
    match resolve_with(
        yt_dlp,
        config,
        query,
        kind,
        max_playlist_len,
        Clients::Preferred,
    )
    .await
    {
        Err(YoutubeError::Failed { .. }) if !config.player_clients.is_empty() => {
            warn!("yt-dlp lookup failed with the preferred clients, retrying with its defaults");
            resolve_with(
                yt_dlp,
                config,
                query,
                kind,
                max_playlist_len,
                Clients::Default,
            )
            .await
        }
        result => result,
    }
}

/// One lookup with the given clients, no retry. For `yt-check`, which tests each path on its own.
/// An album or a playlist phrase takes two `yt-dlp` runs: the search, then the list it found.
pub async fn resolve_with(
    yt_dlp: &Path,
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
            let found = search_list(yt_dlp, config, phrase, ListSearch::Album, clients).await?;
            (found, Some(max_playlist_len))
        }
        (QueryType::Phrase(phrase), SearchKind::Playlist) => {
            let found = search_list(yt_dlp, config, phrase, ListSearch::Playlist, clients).await?;
            (found, Some(max_playlist_len))
        }
    };
    let json = lookup(yt_dlp, config, &target, limit, clients).await?;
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
    yt_dlp: &Path,
    config: &YoutubeConfig,
    phrase: &str,
    kind: ListSearch,
    clients: Clients,
) -> Result<String, YoutubeError> {
    let search = search_url(phrase, kind);
    let json = lookup(
        yt_dlp,
        config,
        search.as_str(),
        Some(SEARCH_RESULTS),
        clients,
    )
    .await?;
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
    yt_dlp: &Path,
    config: &YoutubeConfig,
    target: &str,
    limit: Option<NonZeroUsize>,
    clients: Clients,
) -> Result<Vec<u8>, YoutubeError> {
    let mut run = yt_dlp_command(yt_dlp, config, clients);
    // Private and deleted videos are left out of playlists instead of listed under a placeholder.
    run.command
        .args(["--flat-playlist", "--dump-single-json"])
        .args(["--compat-options", "no-youtube-unavailable-videos"]);
    if let Some(limit) = limit {
        run.command
            .arg("--playlist-items")
            .arg(format!("1:{limit}"));
    }
    Ok(run.output(&[target], LOOKUP, recognised).await?)
}

impl From<RunError<Self>> for YoutubeError {
    fn from(err: RunError<Self>) -> Self {
        match err {
            RunError::Spawn(err) => Self::Spawn(err),
            RunError::Timeout { .. } => Self::Timeout,
            RunError::Known(err) => err,
            RunError::Failed { status, stderr, .. } => Self::Failed { status, stderr },
        }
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

/// A YouTube run of `yt-dlp`: the preferred clients, the cookies and the proxy.
/// Callers add their own options, see `YtDlp`.
pub(super) fn yt_dlp_command(yt_dlp: &Path, config: &YoutubeConfig, clients: Clients) -> YtDlp {
    let mut run = YtDlp::new(yt_dlp);
    let preferred = clients == Clients::Preferred && !config.player_clients.is_empty();
    if preferred {
        run.command.arg("--extractor-args").arg(format!(
            "youtube:player_client={}",
            config.player_clients.join(",")
        ));
    }
    // The preferred clients (`visionos`) do not take cookies, so the account is used only
    // when the `yt-dlp` defaults are.
    run.cookies = config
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
    if let Some(cookies) = &run.cookies {
        run.command.arg("--cookies").arg(cookies.path());
    }
    if let Some(proxy) = &config.proxy {
        run.through(proxy);
        if !proxy.reaches_ffmpeg() {
            // The lookup refuses live streams already, this stops a stream that went live
            // since then before anything connects.
            run.command.args(["--match-filters", "!is_live"]);
        }
    }
    run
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
    /// In seconds, `None` for a live stream.
    #[serde(default)]
    duration: Option<f64>,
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
            duration,
            live_status,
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
            // A live stream has no end, whatever `yt-dlp` says.
            duration: length(duration).filter(|_| live_status != Some(LiveStatus::IsLive)),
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

/// WebM is preferred, it plays from a pipe, M4A may need to seek. Some videos have no
/// audio-only format for a client (seen with `visionos` on videos for kids), then a
/// format with video up to 360p, the decoder skips the video. Its AAC is close to
/// the audio-only formats, a higher resolution would only cost bandwidth.
const STREAM_FORMAT: &str = "bestaudio[ext=webm]/bestaudio/best[height<=360]";

/// Starts `yt-dlp` writing the audio of `id` to its stdout, see `yt_dlp::stream`.
/// Starts with `player_clients`, retries with the `yt-dlp` defaults while no audio has come.
pub fn open(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    start(
        yt_dlp,
        config,
        id,
        Clients::Preferred,
        OPEN_ATTEMPTS,
        stop.clone(),
    )
}

/// One attempt with the given clients, no retry. For `yt-check`, which tests each path on its own.
pub fn open_with(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    start(yt_dlp, config, id, clients, 1, stop.clone())
}

/// The first attempt uses `clients`, retries always use the `yt-dlp` defaults.
fn start(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    attempts: u32,
    stop: Stopper,
) -> Result<AudioInput, YoutubeError> {
    let yt_dlp = yt_dlp.to_path_buf();
    let config = config.clone();
    let spec = StreamSpec {
        url: id.url(),
        format: STREAM_FORMAT,
        prepare: Box::new(move |attempt| {
            let clients = if attempt == 1 {
                clients
            } else {
                Clients::Default
            };
            yt_dlp_command(&yt_dlp, &config, clients)
        }),
        known: |stderr| {
            is_age_restricted(stderr).then(|| io::Error::other(YoutubeError::AgeRestricted))
        },
    };
    yt_dlp::stream(spec, attempts, stop).map_err(YoutubeError::Spawn)
}
