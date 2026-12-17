//! `soundcloud` source: tracks, sets (albums and playlists) and track searches through
//! `yt-dlp` (see `yt_dlp`), without an account.
//!
//! - Without SoundCloud Go+ many label tracks play only a 30 s preview. A stream never
//!   takes one (see `STREAM_FORMAT`). A single track is read with its formats, only they
//!   tell a preview from a track that is 30 s long, and a geo block from a track that
//!   plays. A set is read without them, see `set`.
//! - A track whose streams are all encrypted (DRM) is refused, the bot does not get
//!   around it. Many label tracks are.
//! - The search of `yt-dlp` finds only tracks, an album or a playlist is added by its link.
//! - A set is read with the details of each track (about 0.35 s per track), its entries
//!   in a quick run have no titles.
//!
//! Parts:
//!
//! - `link`: what a link points to, a track, a set or a short link
//! - `set`: the tracks of a set, read in parts
//! - `output`: what `yt-dlp` prints, read into tracks
//! - `stream`: the audio of a track

mod link;
mod output;
mod set;
mod stream;
#[cfg(test)]
mod tests;

use std::{io, num::NonZeroUsize, path::Path, process::ExitStatus};

use tracing::{debug, warn};

use super::yt_dlp::{LOOKUP, PRINTING, Printed, RunError, YtDlp};
use crate::sources::{Choice, Early, Found, QueryType, SearchKind};
use link::{InvalidId, LinkError, SoundcloudLink, parse_link};
use output::{CHECKED_LINE, parse_choices, parse_expanded, parse_first_playable, parse_track};
use set::{per_track, set};
use stream::STREAM_FORMAT;

pub use link::{HOSTS, TrackId, TrackPage};
pub use stream::open;

/// How many results of a search are read, the first one the bot can play wins.
const SEARCH_RESULTS: NonZeroUsize = NonZeroUsize::new(5).expect("not zero");
/// Only the details of a track, no request for the stream of each format. It also turns
/// a geo block and DRM into a warning, so a run with it never fails on one. Only the DRM
/// one names its track, see `drm_protected`. It comes for any encrypted stream, even
/// with plain ones next to it, those are left out too.
const NO_FORMATS: [&str; 3] = [
    "--ignore-no-formats-error",
    "--extractor-args",
    "soundcloud:formats=none",
];

/// Messages go to the chat, so they never contain `yt-dlp` output or paths.
/// Details stay in `source()` and `stderr` for the log.
#[derive(Debug, thiserror::Error)]
pub enum SoundcloudError {
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error(transparent)]
    InvalidId(#[from] InvalidId),
    #[error("yt-dlp could not be started")]
    Spawn(#[source] io::Error),
    #[error("SoundCloud did not answer in time")]
    Timeout,
    #[error("SoundCloud lookup failed")]
    Failed { status: ExitStatus, stderr: String },
    #[error("SoundCloud lookup failed")]
    Json(#[source] serde_json::Error),
    #[error("nothing found on SoundCloud")]
    NoResults,
    #[error("SoundCloud search finds only tracks, add an album or a playlist by its link")]
    NoListSearch,
    /// A SoundCloud Go+ track, the full one needs a subscription.
    #[error("only a 30-second preview of this track is available")]
    Preview,
    /// No format the bot plays: only the original upload, or none at all.
    #[error("SoundCloud offers no stream of this track the bot can play")]
    NoStream,
    #[error("this track is not available in the bot's country")]
    GeoBlocked,
    /// Only encrypted streams.
    #[error("this track is protected by DRM, the bot cannot play it")]
    Drm,
}

/// Finds the track or the tracks of a set, at most `max_playlist_len` of them. `kind`
/// matters only for a phrase, a link says what it is. `yt_dlp` is the program to run.
pub async fn resolve(
    yt_dlp: &Path,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
    early: Option<Early<'_>>,
) -> Result<Found, SoundcloudError> {
    match (query, kind) {
        (QueryType::Phrase(phrase), SearchKind::Track) => search(yt_dlp, phrase).await,
        (QueryType::Phrase(_), SearchKind::Album | SearchKind::Playlist) => {
            Err(SoundcloudError::NoListSearch)
        }
        (QueryType::Link(url), _) => {
            let link = match parse_link(url)? {
                SoundcloudLink::Short(short) => expand(yt_dlp, &short).await?,
                link => link,
            };
            match link {
                SoundcloudLink::Track(target) => track(yt_dlp, &target).await,
                SoundcloudLink::Set(target) => set(yt_dlp, &target, max_playlist_len, early).await,
                SoundcloudLink::Short(_) => Err(LinkError::NotTrackOrSet.into()),
            }
        }
    }
}

/// Where a short link leads, as a link checked like any other before anything is read
/// from it: `yt-dlp` follows a short link to whatever it points to, a profile too. A
/// quick run, one entry of a set and no formats.
async fn expand(yt_dlp: &Path, short: &str) -> Result<SoundcloudLink, SoundcloudError> {
    let mut run = YtDlp::new(yt_dlp);
    run.command
        .args([
            "--dump-single-json",
            "--flat-playlist",
            "--playlist-items",
            "1",
        ])
        .args(NO_FORMATS);
    let json = run.output(&[short], LOOKUP, recognised).await?;
    parse_expanded(&json)
}

/// The first result of a search for `phrase` the bot can play. One run reads the results
/// with their formats in turn and stops at the first that `STREAM_FORMAT` finds a stream
/// of. With none, the first refusal of a result it read is told, it is about the best
/// match. A result it could not read has no line, its reason comes from the error output.
async fn search(yt_dlp: &Path, phrase: &str) -> Result<Found, SoundcloudError> {
    let mut run = YtDlp::new(yt_dlp);
    // Printed before the format is chosen, so a refused result has its line too.
    let line = format!("pre_process:{CHECKED_LINE}");
    run.command
        .args(PRINTING)
        .args(["--print", &line, "--format", STREAM_FORMAT]);
    run.stops_after_first();
    let target = format!("scsearch{SEARCH_RESULTS}:{phrase}");
    let (stdout, failed) = match run
        .output_with_warnings(&[&target], per_track(SEARCH_RESULTS), no_reason)
        .await
    {
        Ok(Printed { stdout, warnings }) => {
            // Without warnings in the run, these are the errors of the results it skipped.
            if !warnings.is_empty() {
                debug!("the search for {phrase} skipped results: {warnings}");
            }
            (stdout, None)
        }
        // Every result was refused or failed, or the search itself did.
        Err(RunError::Failed {
            status,
            stderr,
            stdout,
        }) => (stdout, Some((status, stderr))),
        Err(err) => return Err(err.into()),
    };
    match (parse_first_playable(&stdout), failed) {
        (Err(SoundcloudError::NoResults), Some((status, stderr))) => Err(recognised(&stderr)
            .unwrap_or_else(|| {
                warn!("the search for {phrase} failed with {status}: {stderr}");
                SoundcloudError::Failed { status, stderr }
            })),
        (found, _) => found,
    }
}

/// The first `count` tracks a search for `phrase` finds, for `!search`. One quick run:
/// whether a track plays is found out when it is picked, see `pick`.
pub async fn search_choices(
    yt_dlp: &Path,
    phrase: &str,
    count: NonZeroUsize,
) -> Result<Vec<Choice>, SoundcloudError> {
    parse_choices(&quick_search(yt_dlp, phrase, count).await?)
}

/// The JSON of the first `count` results of a search for `phrase`, without formats.
async fn quick_search(
    yt_dlp: &Path,
    phrase: &str,
    count: NonZeroUsize,
) -> Result<Vec<u8>, SoundcloudError> {
    let mut run = YtDlp::new(yt_dlp);
    run.command.args(["--flat-playlist", "--dump-single-json"]);
    let target = format!("scsearch{count}:{phrase}");
    Ok(run.output(&[&target], LOOKUP, recognised).await?)
}

/// A track picked from `!search`, read with its formats like the result of a search.
pub async fn pick(yt_dlp: &Path, id: TrackId) -> Result<Found, SoundcloudError> {
    track(yt_dlp, &id.url()).await
}

/// A single track, read with its formats: a preview, a geo block or a track with no
/// stream is refused before it reaches the queue.
async fn track(yt_dlp: &Path, target: &str) -> Result<Found, SoundcloudError> {
    let json = with_formats(yt_dlp)
        .output(&[target], LOOKUP, recognised)
        .await?;
    parse_track(&json)
}

/// A run that prints each target with its formats, see `CHECKED_LINE`.
fn with_formats(yt_dlp: &Path) -> YtDlp {
    let mut run = YtDlp::new(yt_dlp);
    run.command.args(PRINTING).args(["--print", CHECKED_LINE]);
    run
}

impl From<RunError<Self>> for SoundcloudError {
    fn from(err: RunError<Self>) -> Self {
        match err {
            RunError::Spawn(err) => Self::Spawn(err),
            RunError::Timeout { .. } => Self::Timeout,
            RunError::Known(err) => err,
            RunError::Failed { status, stderr, .. } => Self::Failed { status, stderr },
        }
    }
}

/// For a run over several tracks: a reason in the error output belongs to one of them,
/// not to the whole run.
fn no_reason(_: &str) -> Option<SoundcloudError> {
    None
}

/// A reason in the error output that the chat can be told as it is.
fn recognised(stderr: &str) -> Option<SoundcloudError> {
    let stderr = stderr.to_ascii_lowercase();
    if is_geo_blocked(&stderr) {
        Some(SoundcloudError::GeoBlocked)
    } else if stderr.contains("drm protected") {
        Some(SoundcloudError::Drm)
    } else if has_no_stream(&stderr) {
        Some(SoundcloudError::NoStream)
    } else {
        None
    }
}

/// `stderr` is in lowercase.
fn is_geo_blocked(stderr: &str) -> bool {
    stderr.contains("not available from your location")
}

/// What `yt-dlp` says when a track has no format or `STREAM_FORMAT` leaves none.
/// `stderr` is in lowercase.
fn has_no_stream(stderr: &str) -> bool {
    [
        "requested format is not available",
        "no video formats found",
    ]
    .iter()
    .any(|reason| stderr.contains(reason))
}
