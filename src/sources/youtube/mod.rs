//! `youtube` source: videos, playlists, YouTube Music albums and searches, through
//! `yt-dlp` (see `yt_dlp`), with the preferred clients, cookies and the proxy.
//!
//! - `link`: what a link points to, a video or a playlist
//! - `search`: albums and playlists found by a phrase, for `!play` and `!search`
//! - `output`: the JSON of `yt-dlp` read into tracks
//! - `prefetched`: the JSON of a video kept from its lookup, its stream starts from it
//! - `stream`: the audio of a video

mod link;
mod output;
mod prefetched;
mod search;
mod stream;
#[cfg(test)]
mod tests;

use std::{
    num::NonZeroUsize, ops::RangeInclusive, path::Path, process::ExitStatus, time::Duration,
};

use tracing::{debug, warn};

use super::yt_dlp::{self, LOOKUP, LOOKUP_TIMEOUT, Limits, RunError, YtDlp};
use crate::{
    config::YoutubeConfig,
    sources::{
        Choice, Early, Found, Location, Playlist, QueryType, SearchKind, cookies::CookieCopy,
    },
};
use link::{InvalidId, LinkError, YoutubeLink, parse_link};
use output::{Live, parse, parse_choices};
use search::{ListSearch, search_albums, search_list, search_playlists};

pub use link::{HOSTS, PlaylistId, VideoId};
pub use prefetched::Prefetched;
pub use stream::{open, open_with};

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
    /// YouTube takes the address of the server for a bot, see `is_bot_check`.
    #[error(
        "YouTube asks to sign in to confirm this is not a bot, the admin can set or renew cookies_file, or use a proxy"
    )]
    BotCheck,
    /// `yt-dlp` hands live streams to ffmpeg, which takes only an `http://` proxy.
    #[error("live streams cannot play through the proxy")]
    LiveThroughProxy,
    /// A scheduled live stream or premiere, it has no audio until it starts.
    #[error("this stream or premiere has not started yet")]
    Upcoming,
}

/// How many results a phrase of `!play` reads, the first video wins.
const TRACK_SEARCH_RESULTS: usize = 5;

/// The videos of a list read in its first part, when the lookup has an `Early`. YouTube
/// gives a list in pages of 100, the first one takes as long as a shorter list, about
/// 2 s. A list of 500 took 4 s before anything played.
const FIRST_PART: NonZeroUsize = NonZeroUsize::new(100).expect("not zero");

/// Finds the track, the album or the playlist, first with `player_clients`, then with the
/// `yt-dlp` defaults if that fails. A playlist or an album gives at most
/// `max_playlist_len` tracks. `kind` matters only for a phrase, a link says what it is.
/// With `early`, a longer list goes to it in two parts, the first page as soon as it is
/// read, see `read_rest`.
pub async fn resolve(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
    early: Option<Early<'_>>,
) -> Result<Found, YoutubeError> {
    let first_len = match early {
        Some(_) => max_playlist_len.min(FIRST_PART),
        None => max_playlist_len,
    };
    let first = |clients| first_part(yt_dlp, config, query, kind, first_len, clients);
    let (part, clients) = match first(Clients::Preferred).await {
        Err(err) if worth_retry(&err, config) => {
            warn!(
                "yt-dlp lookup with the preferred clients failed ({err}), retrying with its defaults"
            );
            (first(Clients::Default).await?, Clients::Default)
        }
        result => (result?, Clients::Preferred),
    };
    let Part { found, list } = part;
    // Without its size a list goes on, a rest with nothing to play ends it quietly.
    if let Some(early) = early
        && let Some(target) = list
        && first_len < max_playlist_len
        && let Some(playlist) = &found.playlist
        && playlist.total.is_none_or(|total| total > first_len.get())
    {
        let playlist = playlist.clone();
        early(found);
        let rest = first_len.get() + 1..=max_playlist_len.get();
        return read_rest(yt_dlp, config, &target, rest, clients, playlist).await;
    }
    Ok(found)
}

/// The videos of the list `target` in `items`, after its first part went out. A failure
/// is tried once more, after a bot check with the `yt-dlp` defaults like `resolve`, a
/// passing one would cut the list short, then it ends the list:
/// the bot tells it with the part that went out. A timeout is not, a run of the same
/// size would take as long. A part with nothing to play ends it quietly.
async fn read_rest(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    target: &str,
    items: RangeInclusive<usize>,
    clients: Clients,
    playlist: Playlist,
) -> Result<Found, YoutubeError> {
    let read = async |clients| {
        let json = lookup(yt_dlp, config, target, Some(items.clone()), clients).await?;
        parse(&json, live(config))
    };
    let result = match read(clients).await {
        Err(err @ YoutubeError::Failed { .. }) => {
            warn!("reading the rest of {target} failed ({err}), trying again");
            read(clients).await
        }
        Err(err @ YoutubeError::BotCheck)
            if clients == Clients::Preferred && worth_retry(&err, config) =>
        {
            read(Clients::Default).await
        }
        result => result,
    };
    match result {
        Err(
            err @ (YoutubeError::NoResults
            | YoutubeError::Upcoming
            | YoutubeError::LiveThroughProxy),
        ) => {
            // Past the end of a list whose size came too big, or only streams left out.
            debug!("the rest of {target} has nothing to play: {err}");
            Ok(Found {
                tracks: Vec::new(),
                playlist: Some(playlist),
            })
        }
        Err(err) => {
            warn!("reading the rest of {target} failed ({err}), the list ends there");
            Err(err)
        }
        found => found,
    }
}

/// The first `count` videos, albums or playlists a search for `phrase` finds, for
/// `!search`. Retried with the `yt-dlp` defaults like `resolve`.
pub async fn search(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    phrase: &str,
    kind: SearchKind,
    count: NonZeroUsize,
) -> Result<Vec<Choice>, YoutubeError> {
    let search = async |clients| match kind {
        SearchKind::Track => {
            let target = format!("ytsearch{count}:{phrase}");
            let json = lookup(yt_dlp, config, &target, None, clients).await?;
            parse_choices(&json, live(config))
        }
        SearchKind::Album => search_albums(yt_dlp, config, phrase, count, clients).await,
        SearchKind::Playlist => search_playlists(yt_dlp, config, phrase, count, clients).await,
    };
    match search(Clients::Preferred).await {
        Err(err) if worth_retry(&err, config) => {
            warn!(
                "yt-dlp search with the preferred clients failed ({err}), retrying with its defaults"
            );
            search(Clients::Default).await
        }
        result => result,
    }
}

/// Whether a run with the preferred clients that failed with `err` is tried again with the
/// `yt-dlp` defaults. An age check is passed only with the cookies, see `cookies_left_out`.
fn worth_retry(err: &YoutubeError, config: &YoutubeConfig) -> bool {
    match err {
        YoutubeError::Failed { .. } | YoutubeError::BotCheck => !config.player_clients.is_empty(),
        YoutubeError::AgeRestricted => cookies_left_out(config, Clients::Preferred),
        _ => false,
    }
}

/// Whether a run with `clients` goes without the cookies of the config, which a run with
/// the `yt-dlp` defaults takes, see `yt_dlp_command`.
fn cookies_left_out(config: &YoutubeConfig, clients: Clients) -> bool {
    uses_player_clients(config, clients) && config.cookies_file.is_some()
}

/// Whether a run with `clients` passes `player_clients`, which take no cookies.
fn uses_player_clients(config: &YoutubeConfig, clients: Clients) -> bool {
    clients == Clients::Preferred && !config.player_clients.is_empty()
}

/// Whether live streams may be found: not through a proxy ffmpeg cannot use.
fn live(config: &YoutubeConfig) -> Live {
    match &config.proxy {
        Some(proxy) if !proxy.reaches_ffmpeg() => Live::Refused,
        _ => Live::Allowed,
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
    let part = first_part(yt_dlp, config, query, kind, max_playlist_len, clients).await?;
    Ok(part.found)
}

/// What `first_part` found.
struct Part {
    found: Found,
    /// The list it read the start of, `None` for a video or a phrase of tracks.
    list: Option<String>,
}

/// A lookup with the given clients: the video, or the first `max_playlist_len` videos of
/// a list.
async fn first_part(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
    clients: Clients,
) -> Result<Part, YoutubeError> {
    let (target, limit) = match (query, kind) {
        (QueryType::Link(url), _) => match parse_link(url)? {
            YoutubeLink::Video(video_id) => (video_id.url(), None),
            YoutubeLink::Playlist(playlist_id) => (playlist_id.url(), Some(max_playlist_len)),
        },
        // The first results may be a channel or a playlist, `parse` leaves them out.
        (QueryType::Phrase(phrase), SearchKind::Track) => {
            (format!("ytsearch{TRACK_SEARCH_RESULTS}:{phrase}"), None)
        }
        (QueryType::Phrase(phrase), SearchKind::Album) => {
            let found = search_list(yt_dlp, config, phrase, ListSearch::Album, clients).await?;
            (found, Some(max_playlist_len))
        }
        (QueryType::Phrase(phrase), SearchKind::Playlist) => {
            let found = search_list(yt_dlp, config, phrase, ListSearch::Playlist, clients).await?;
            (found, Some(max_playlist_len))
        }
    };
    let items = limit.map(|limit| 1..=limit.get());
    let json = lookup(yt_dlp, config, &target, items, clients).await?;
    let mut found = parse(&json, live(config))?;
    // Only a list has a limit, and it keeps its playlist even with one video.
    let list = limit.map(|_| target);
    if list.is_none() {
        found.playlist = None;
        found.tracks.truncate(1);
        // A link without a limit is one video, the only lookup that gives its formats.
        if matches!(query, QueryType::Link(_)) {
            keep_formats(&mut found, &json, config, clients);
        }
    }
    Ok(Part { found, list })
}

/// Keeps the JSON of a video with its track, its stream starts from it, see `Prefetched`.
/// Only from the preferred clients: the first attempt of the stream runs like them,
/// without the cookies the links of the `yt-dlp` defaults may need. Not for a live
/// stream, its formats are lists of parts that change as it goes.
fn keep_formats(found: &mut Found, json: &[u8], config: &YoutubeConfig, clients: Clients) {
    if uses_player_clients(config, clients)
        && let Some(track) = found.tracks.first_mut()
        && track.duration.is_some()
        && let Location::Youtube { prefetched, .. } = &mut track.location
    {
        *prefetched = Prefetched::new(json);
    }
}

/// One `yt-dlp` run that prints JSON about `target`, a playlist cut to its entries in
/// `items`, counting from 1.
async fn lookup(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    target: &str,
    items: Option<RangeInclusive<usize>>,
    clients: Clients,
) -> Result<Vec<u8>, YoutubeError> {
    let run = lookup_command(yt_dlp, config, items, clients);
    let result = run.output(&[target], LOOKUP, recognised).await;
    // Only the admin can help, and the chat may be the only one to hear it otherwise.
    if let Err(RunError::Known(YoutubeError::BotCheck)) = &result {
        let with = if uses_player_clients(config, clients) {
            "the preferred clients"
        } else if config.cookies_file.is_some() {
            "the yt-dlp defaults and the cookies"
        } else {
            "the yt-dlp defaults"
        };
        warn!("YouTube asked a lookup with {with} to sign in to confirm it is not a bot");
    }
    Ok(result?)
}

/// `lookup` of several playlists in one run, the JSON of each on its own line, in the
/// order of `targets`. A playlist `yt-dlp` could not read has the line `null`. A run that
/// failed or took too long gives the lines it printed, as long as one of them is a
/// playlist. Otherwise it is an error, so `search` tries the default clients.
async fn lookup_each(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    targets: &[&str],
    limit: NonZeroUsize,
    clients: Clients,
) -> Result<Vec<u8>, YoutubeError> {
    let run = lookup_command(yt_dlp, config, Some(1..=limit.get()), clients);
    let len = u32::try_from(targets.len()).unwrap_or(u32::MAX);
    let limits = Limits {
        total: LOOKUP_TIMEOUT.saturating_add(PLAYLIST_TIME.saturating_mul(len)),
        silence: yt_dlp::silence(),
    };
    // A reason in the error output belongs to one of them, not to the whole run.
    match run.output(targets, limits, |_| None).await {
        Ok(lines) => Ok(lines),
        Err(RunError::Failed { stdout, .. } | RunError::Timeout { stdout })
            if has_playlist(&stdout) =>
        {
            Ok(stdout)
        }
        Err(err) => Err(err.into()),
    }
}

/// How much longer `lookup_each` may take for each playlist. One takes about a second.
const PLAYLIST_TIME: Duration = Duration::from_secs(3);

/// Whether the lines of `lookup_each` have one that is not `null`.
fn has_playlist(lines: &[u8]) -> bool {
    lines
        .split(|&byte| byte == b'\n')
        .map(<[u8]>::trim_ascii)
        .any(|line| !line.is_empty() && line != b"null")
}

/// The run of `lookup`, without its targets.
fn lookup_command(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    items: Option<RangeInclusive<usize>>,
    clients: Clients,
) -> YtDlp {
    let mut run = yt_dlp_command(yt_dlp, config, clients);
    // Private and deleted videos are left out of playlists instead of listed under a placeholder.
    run.command
        .args(["--flat-playlist", "--dump-single-json"])
        .args(["--compat-options", "no-youtube-unavailable-videos"]);
    if let Some(items) = items {
        run.command
            .arg("--playlist-items")
            .arg(format!("{}:{}", items.start(), items.end()));
    }
    run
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
    } else if is_bot_check(stderr) {
        Some(YoutubeError::BotCheck)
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

/// A check only a signed-in account passes: an age gate, or YouTube taking the address
/// for a bot. The preferred clients run without the cookies, another run of them would not help.
fn needs_account(stderr: &str) -> bool {
    is_age_restricted(stderr) || is_bot_check(stderr)
}

/// YouTube asks to `Sign in to confirm you're not a bot`, mostly from the address of a data center.
fn is_bot_check(stderr: &str) -> bool {
    stderr.to_ascii_lowercase().contains("not a bot")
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
fn yt_dlp_command(yt_dlp: &Path, config: &YoutubeConfig, clients: Clients) -> YtDlp {
    let mut run = YtDlp::new(yt_dlp);
    let preferred = uses_player_clients(config, clients);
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
