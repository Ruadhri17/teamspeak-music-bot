//! `soundcloud` source: tracks, sets (albums and playlists) and track searches through
//! `yt-dlp` (see `yt_dlp`), without an account.
//!
//! - Without SoundCloud Go+ many label tracks play only a 30 s preview. A stream never
//!   takes one (see `STREAM_FORMAT`), lookups leave out tracks of that length.
//! - The search of `yt-dlp` finds only tracks, an album or a playlist is added by its link.
//! - A set is read with the details of each track (about 0.35 s per track), its entries
//!   in a quick run have no titles.

use std::{io, num::NonZeroUsize, path::Path, process::ExitStatus, str::FromStr, time::Duration};

use serde::Deserialize;
use tracing::{debug, warn};
use url::Url;

use super::yt_dlp::{self, LOOKUP_TIMEOUT, RunError, StreamSpec, YtDlp};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{Found, Location, Playlist, QueryType, SearchKind, TrackRef},
};

/// Hosts that `sources/mod.rs` sends here. Compared exactly, a lookalike host never passes.
pub const HOSTS: &[&str] = &[
    "soundcloud.com",
    "www.soundcloud.com",
    "m.soundcloud.com",
    SHORT_HOST,
];
/// Short links of the app, they redirect to a track or a set.
const SHORT_HOST: &str = "on.soundcloud.com";
const SITE_URL: &str = "https://soundcloud.com/";
const TRACK_URL: &str = "https://api.soundcloud.com/tracks/";
/// Pages of a user that list tracks, the second part of `soundcloud.com/<user>/<page>`.
const USER_PAGES: &[&str] = &[
    "tracks",
    "albums",
    "sets",
    "reposts",
    "likes",
    "spotlight",
    "comments",
    "popular-tracks",
    "followers",
    "following",
];
/// First parts of a path that are pages of the site, not users.
const SITE_PAGES: &[&str] = &["discover", "search", "stations", "stream", "you", "charts"];
/// The start of the last part of a private link, its secret token.
const SECRET_TOKEN: &str = "s-";
/// How many results of a search are read, the first one that is not a preview wins.
const SEARCH_RESULTS: NonZeroUsize = NonZeroUsize::new(5).expect("not zero");
/// The length SoundCloud gives a Go+ track it plays only as a preview.
const PREVIEW_SECONDS: f64 = 30.0;
/// Reading a track of a set takes about 0.35 s, this leaves room for a slow answer.
const SET_TRACK_TIME: Duration = Duration::from_secs(1);
/// There are no clients to change, a second attempt only helps with a passing failure.
const OPEN_ATTEMPTS: u32 = 2;
/// The best stream, never the original upload (`download`, may be a large WAV) or a
/// preview. A track with only a preview has no format left, see `is_preview_only`.
const STREAM_FORMAT: &str = "bestaudio[format_id!=download][format_id!*=preview]";

/// Never contains the rejected text, the message may go to the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid SoundCloud id")]
pub struct InvalidId;

/// The number SoundCloud gives a track, checked when created. It stays the same when the
/// track or its user is renamed, its link does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackId(u64);

impl FromStr for TrackId {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `u64::from_str` also takes a leading `+`.
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidId);
        }
        s.parse().map(Self).map_err(|_| InvalidId)
    }
}

impl TrackId {
    pub fn url(self) -> String {
        format!("{TRACK_URL}{}", self.0)
    }
}

/// What a SoundCloud link points to, as the URL `yt-dlp` gets: only the parts that were
/// checked, without the query (`?in=` of a track opened from a set, tracking parameters).
#[derive(Debug, PartialEq, Eq)]
pub enum SoundcloudLink {
    Track(String),
    /// An album or a playlist.
    Set(String),
    /// A link of the app, a track or a set: the output of `yt-dlp` tells which.
    Short(String),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not a SoundCloud link")]
    NotSoundcloud,
    #[error("this SoundCloud link does not point to a track, an album or a playlist")]
    NotTrackOrSet,
    #[error("private SoundCloud links are not supported")]
    Private,
}

/// The characters of a part of a SoundCloud link: a user, a track or a set.
fn is_permalink(part: &str) -> bool {
    (1..=255).contains(&part.len())
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A track opened from a set (`?in=<user>/sets/<set>`) gives the track, a whole set is
/// only added on purpose.
pub fn parse_link(url: &Url) -> Result<SoundcloudLink, LinkError> {
    let host = url.host_str().unwrap_or_default();
    if !HOSTS.contains(&host) {
        return Err(LinkError::NotSoundcloud);
    }
    let parts: Vec<&str> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    if !parts.iter().all(|part| is_permalink(part)) {
        return Err(LinkError::NotTrackOrSet);
    }
    if host == SHORT_HOST {
        return match parts[..] {
            [code] => Ok(SoundcloudLink::Short(format!(
                "https://{SHORT_HOST}/{code}"
            ))),
            _ => Err(LinkError::NotTrackOrSet),
        };
    }
    match parts[..] {
        [user, ..] if SITE_PAGES.contains(&user) => Err(LinkError::NotTrackOrSet),
        [user, "sets", set] => Ok(SoundcloudLink::Set(format!("{SITE_URL}{user}/sets/{set}"))),
        [_, "sets", _, token] if token.starts_with(SECRET_TOKEN) => Err(LinkError::Private),
        [_, track, token] if !USER_PAGES.contains(&track) && token.starts_with(SECRET_TOKEN) => {
            Err(LinkError::Private)
        }
        [user, track] if !USER_PAGES.contains(&track) => {
            Ok(SoundcloudLink::Track(format!("{SITE_URL}{user}/{track}")))
        }
        _ => Err(LinkError::NotTrackOrSet),
    }
}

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
    #[error("this track is not available in the bot's country")]
    GeoBlocked,
}

/// Finds the track or the tracks of a set, at most `max_playlist_len` of them. `kind`
/// matters only for a phrase, a link says what it is. `yt_dlp` is the program to run.
pub async fn resolve(
    yt_dlp: &Path,
    query: &QueryType,
    kind: SearchKind,
    max_playlist_len: NonZeroUsize,
) -> Result<Found, SoundcloudError> {
    match (query, kind) {
        (QueryType::Phrase(phrase), SearchKind::Track) => search(yt_dlp, phrase).await,
        (QueryType::Phrase(_), SearchKind::Album | SearchKind::Playlist) => {
            Err(SoundcloudError::NoListSearch)
        }
        (QueryType::Link(url), _) => {
            let (target, timeout) = match parse_link(url)? {
                SoundcloudLink::Track(target) => (target, LOOKUP_TIMEOUT),
                SoundcloudLink::Set(target) | SoundcloudLink::Short(target) => {
                    (target, set_timeout(max_playlist_len))
                }
            };
            let json = details(yt_dlp, &target, max_playlist_len, timeout).await?;
            parse_details(&json)
        }
    }
}

/// Enough for a set of `len` tracks.
fn set_timeout(len: NonZeroUsize) -> Duration {
    let len = u32::try_from(len.get()).unwrap_or(u32::MAX);
    LOOKUP_TIMEOUT.saturating_add(SET_TRACK_TIME.saturating_mul(len))
}

/// The first result of a search for `phrase` that is not a preview. A quick run: the
/// results have their titles and lengths already.
async fn search(yt_dlp: &Path, phrase: &str) -> Result<Found, SoundcloudError> {
    let mut run = YtDlp::new(yt_dlp);
    run.command.args(["--flat-playlist", "--dump-single-json"]);
    let target = format!("scsearch{SEARCH_RESULTS}:{phrase}");
    let json = output(run, &target, LOOKUP_TIMEOUT).await?;
    parse_search(&json)
}

/// Everything about a track or the tracks of a set, but no streams: finding them for
/// each track would take one more request per format. A stream checks its formats when
/// it starts.
async fn details(
    yt_dlp: &Path,
    target: &str,
    limit: NonZeroUsize,
    timeout: Duration,
) -> Result<Vec<u8>, SoundcloudError> {
    let mut run = YtDlp::new(yt_dlp);
    run.command
        .args(["--dump-single-json", "--ignore-no-formats-error"])
        .args(["--extractor-args", "soundcloud:formats=none"])
        .arg("--playlist-items")
        .arg(format!("1:{limit}"));
    output(run, target, timeout).await
}

async fn output(run: YtDlp, target: &str, timeout: Duration) -> Result<Vec<u8>, SoundcloudError> {
    run.output(target, timeout).await.map_err(|err| match err {
        RunError::Spawn(err) => SoundcloudError::Spawn(err),
        RunError::Timeout => SoundcloudError::Timeout,
        // A recognised reason is in the error itself, the full output only helps with debugging.
        RunError::Failed { status, stderr } => match recognised(&stderr) {
            Some(known) => {
                debug!("yt-dlp lookup failed with {status}: {stderr}");
                known
            }
            None => {
                warn!("yt-dlp lookup failed with {status}: {stderr}");
                SoundcloudError::Failed { status, stderr }
            }
        },
    })
}

/// A reason in the error output that the chat can be told as it is.
fn recognised(stderr: &str) -> Option<SoundcloudError> {
    if is_geo_blocked(stderr) {
        Some(SoundcloudError::GeoBlocked)
    } else if is_preview_only(stderr) {
        Some(SoundcloudError::Preview)
    } else {
        None
    }
}

fn is_geo_blocked(stderr: &str) -> bool {
    stderr
        .to_ascii_lowercase()
        .contains("not available from your location")
}

/// What `yt-dlp` says when `STREAM_FORMAT` leaves no format, which happens when the
/// track has only a preview.
fn is_preview_only(stderr: &str) -> bool {
    stderr
        .to_ascii_lowercase()
        .contains("requested format is not available")
}

/// The shapes of the output, told apart by `_type`. Any other `_type` is a `Json`
/// error, an unknown shape is never guessed.
#[derive(Deserialize)]
#[serde(tag = "_type", rename_all = "lowercase")]
enum Output {
    /// A link to a single track.
    Video(Entry),
    /// A set, or a search.
    Playlist {
        #[serde(default)]
        title: Option<String>,
        /// The whole set, `entries` holds at most the requested part of it.
        #[serde(default)]
        playlist_count: Option<usize>,
        entries: Vec<Entry>,
    },
}

/// Only the fields the bot needs, `yt-dlp` sends many more.
#[derive(Deserialize)]
struct Entry {
    id: String,
    title: String,
    #[serde(default)]
    duration: Option<f64>,
}

impl Entry {
    /// Lookups do not read the formats, so a preview is told by its length.
    /// SoundCloud gives the length in whole milliseconds, `yt-dlp` divides it by 1000, so
    /// a preview is exactly `PREVIEW_SECONDS`.
    fn is_preview(&self) -> bool {
        self.duration == Some(PREVIEW_SECONDS)
    }

    /// The title as the user wrote it, it often holds the artist too. The artist fields
    /// are not reliable on SoundCloud, sometimes they hold the user who uploaded it.
    fn into_track(self) -> Result<TrackRef, InvalidId> {
        Ok(TrackRef {
            location: Location::Soundcloud(self.id.parse()?),
            title: self.title,
            artist: None,
        })
    }
}

/// The first result that is not a preview. The id is checked again, the output of
/// `yt-dlp` is not trusted.
pub(super) fn parse_search(json: &[u8]) -> Result<Found, SoundcloudError> {
    let entries = match serde_json::from_slice(json).map_err(SoundcloudError::Json)? {
        Output::Playlist { entries, .. } => entries,
        Output::Video(entry) => vec![entry],
    };
    if entries.is_empty() {
        return Err(SoundcloudError::NoResults);
    }
    let entry = entries
        .into_iter()
        .find(|entry| !entry.is_preview())
        .ok_or(SoundcloudError::Preview)?;
    Ok(Found::track(entry.into_track()?))
}

/// A track, or the tracks of a set in order. Previews are left out of a set and refused
/// as a track. A set of only previews is refused too.
pub(super) fn parse_details(json: &[u8]) -> Result<Found, SoundcloudError> {
    match serde_json::from_slice(json).map_err(SoundcloudError::Json)? {
        Output::Video(entry) if entry.is_preview() => Err(SoundcloudError::Preview),
        Output::Video(entry) => Ok(Found::track(entry.into_track()?)),
        Output::Playlist {
            title,
            playlist_count,
            entries,
        } => {
            if entries.is_empty() {
                return Err(SoundcloudError::NoResults);
            }
            let all = entries.len();
            let tracks = entries
                .into_iter()
                .filter(|entry| !entry.is_preview())
                .map(Entry::into_track)
                .collect::<Result<Vec<_>, _>>()?;
            if tracks.is_empty() {
                return Err(SoundcloudError::Preview);
            }
            if tracks.len() < all {
                debug!("{} previews left out of the set", all - tracks.len());
            }
            Ok(Found {
                tracks,
                playlist: Some(Playlist {
                    title: title.unwrap_or_default(),
                    total: playlist_count,
                }),
            })
        }
    }
}

/// Starts `yt-dlp` writing the audio of `id` to its stdout, see `yt_dlp::stream`.
pub fn open(yt_dlp: &Path, id: TrackId, stop: &Stopper) -> Result<AudioInput, SoundcloudError> {
    let path = yt_dlp.to_path_buf();
    let spec = StreamSpec {
        url: id.url(),
        format: STREAM_FORMAT,
        prepare: Box::new(move |_| YtDlp::new(&path)),
        known: |stderr| recognised(stderr).map(io::Error::other),
    };
    yt_dlp::stream(spec, OPEN_ATTEMPTS, stop.clone()).map_err(SoundcloudError::Spawn)
}
