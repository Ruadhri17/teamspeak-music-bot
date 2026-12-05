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

use std::{
    collections::{HashMap, HashSet},
    io,
    num::NonZeroUsize,
    path::Path,
    process::ExitStatus,
    str::FromStr,
    time::Duration,
};

use serde::Deserialize;
use tracing::{debug, warn};
use url::Url;

use super::yt_dlp::{
    self, LOOKUP, LOOKUP_TIMEOUT, Limits, Printed, RunError, StreamSpec, YtDlp, length,
};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{Early, Found, Location, Playlist, QueryType, SearchKind, TrackRef},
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
/// How many results of a search are read, the first one the bot can play wins.
const SEARCH_RESULTS: NonZeroUsize = NonZeroUsize::new(5).expect("not zero");
/// The length SoundCloud gives a Go+ track it plays only as a preview. A track of a set
/// this long is checked with its formats, a real track may be this long too.
const PREVIEW_SECONDS: f64 = 30.0;
/// Lengths closer than this are the same, a length is never compared with `==`.
const LENGTH_TOLERANCE: f64 = 0.001;
/// Reading a track of a set takes about 0.35 s, checking one with its formats about 1 s,
/// this leaves room for a slow answer. A run that stalls ends sooner, see `per_track`.
const SET_TRACK_TIME: Duration = Duration::from_secs(1);
/// The tracks of a set read in its first part: few, so they play within seconds.
const FIRST_PART: usize = 10;
/// The tracks of a set read in each later part. Every part reads the set again, a larger
/// part spreads that.
const PART: usize = 50;
/// There are no clients to change, a second attempt only helps with a passing failure.
const OPEN_ATTEMPTS: u32 = 2;
/// The best stream, never the original upload (`download`, may be a large WAV) or a
/// preview. A track with only those has no format left, see `has_no_stream`.
const STREAM_FORMAT: &str = "bestaudio[format_id!=download][format_id!*=preview]";
/// The format of the original upload, see `STREAM_FORMAT`.
const ORIGINAL_FORMAT: &str = "download";
/// What the id of a preview format holds, see `STREAM_FORMAT`.
const PREVIEW_FORMAT: &str = "preview";
/// Only the details of a track, no request for the stream of each format. It also turns
/// a geo block and DRM into a warning, so a run with it never fails on one. Only the DRM
/// one names its track, see `drm_protected`. It comes for any encrypted stream, even
/// with plain ones next to it, those are left out too.
const NO_FORMATS: [&str; 3] = [
    "--ignore-no-formats-error",
    "--extractor-args",
    "soundcloud:formats=none",
];
/// For a run that prints its own lines of JSON (`--print`) instead of everything
/// `yt-dlp` knows: about 130 bytes for a track instead of 6 KB. A field it does not have is
/// `null`, and `--simulate` keeps it from checking a stream it would not download.
const PRINTING: [&str; 3] = ["--simulate", "--output-na-placeholder", "null"];
/// The set itself, printed after its tracks, see `Line::Set`.
pub(super) const SET_LINE: &str =
    r#"playlist:{"kind": "set", "title": %(title)j, "count": %(playlist_count)j}"#;
/// A track of a set without its formats, see `Line::Track`.
pub(super) const TRACK_LINE: &str = r#"{"kind": "track", "id": %(id)j, "title": %(title)j, "duration": %(duration)j, "page": %(webpage_url)j}"#;
/// A track with its formats, see `Line::Checked`.
pub(super) const CHECKED_LINE: &str = r#"{"kind": "checked", "id": %(id)j, "title": %(title)j, "duration": %(duration)j, "page": %(webpage_url)j, "formats": %(formats.:.format_id)j}"#;
/// What `yt-dlp` says of a track with an encrypted stream and no other format, in
/// lowercase. Without `NO_FORMATS` only a track whose streams are all encrypted.
const DRM_REASON: &str = "this video is drm protected";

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

/// The page of a track on `soundcloud.com`, a link that `parse_link` takes as a track.
/// Only letters, digits, `-`, `_` and `/` after the site, so it is safe in a chat link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackPage(String);

impl TrackPage {
    /// `None` for anything but the page of a track, the output of `yt-dlp` is not trusted.
    fn parse(url: &str) -> Option<Self> {
        match parse_link(&Url::parse(url).ok()?) {
            Ok(SoundcloudLink::Track(page)) => Some(Self(page)),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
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

/// For a run over `len` tracks that prints each one when it is read: enough time for all
/// of them, but a run that prints nothing for as long as a lookup takes has stalled.
fn per_track(len: NonZeroUsize) -> Limits {
    let len = u32::try_from(len.get()).unwrap_or(u32::MAX);
    Limits {
        total: LOOKUP_TIMEOUT.saturating_add(SET_TRACK_TIME.saturating_mul(len)),
        silence: yt_dlp::silence(),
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

/// The first result of a search for `phrase` the bot can play. The results come from a
/// quick run, then each one is read with its formats until one passes.
async fn search(yt_dlp: &Path, phrase: &str) -> Result<Found, SoundcloudError> {
    let mut run = YtDlp::new(yt_dlp);
    run.command.args(["--flat-playlist", "--dump-single-json"]);
    let target = format!("scsearch{SEARCH_RESULTS}:{phrase}");
    let json = run.output(&[&target], LOOKUP, recognised).await?;
    // The first refusal is told when no result passes, it is about the best match.
    let mut refused = None;
    for id in parse_search(&json)? {
        match track(yt_dlp, &id.url()).await {
            Err(
                err @ (SoundcloudError::Preview
                | SoundcloudError::NoStream
                | SoundcloudError::Drm
                | SoundcloudError::GeoBlocked
                | SoundcloudError::Failed { .. }),
            ) => {
                refused.get_or_insert(err);
            }
            found => return found,
        }
    }
    Err(refused.unwrap_or(SoundcloudError::NoResults))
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

/// The tracks of a set in order, at most `limit` of them. With `early` they are read in
/// parts: a part goes to `early` as soon as it is read when more follow, the last one is
/// returned. A part with nothing to play does not end the set, the set is refused only
/// when no part has a track. A later part that cannot be read is tried once more, then
/// ends the set with its error, the bot tells it with what went out before.
async fn set(
    yt_dlp: &Path,
    target: &str,
    limit: NonZeroUsize,
    early: Option<Early<'_>>,
) -> Result<Found, SoundcloudError> {
    let mut size = if early.is_some() {
        FIRST_PART
    } else {
        limit.get()
    };
    let mut first: usize = 1;
    let mut sent = None;
    let mut refused = None;
    loop {
        let last = limit.get().min(first.saturating_add(size - 1));
        let len = NonZeroUsize::new(last + 1 - first).expect("a part holds at least one track");
        let read = match read_part(yt_dlp, target, first, len).await {
            // A passing failure of a later part would cut the set short, it is tried again.
            Err(err) if first > 1 => {
                warn!("reading tracks {first} to {last} of {target} failed, trying again: {err}");
                read_part(yt_dlp, target, first, len).await
            }
            read => read,
        };
        let (part, checked) = match read {
            Ok(read) => read,
            Err(err) => {
                if first > 1 {
                    warn!(
                        "reading tracks {first} to {last} of {target} failed, the set ends there: {err}"
                    );
                }
                return Err(err);
            }
        };
        // Without a count, a part that still lists tracks may have more after it.
        let more = last < limit.get()
            && match part.total {
                Some(total) => last < total,
                None => !part.entries.is_empty(),
            };
        match part.finish(&checked) {
            Ok(found) if !more => return Ok(found),
            Ok(found) => {
                sent = found.playlist.clone();
                if let Some(early) = early {
                    early(found);
                }
            }
            Err(err) => {
                left_out(target, first, last, &err);
                if !more {
                    return ended(sent, refused.unwrap_or(err));
                }
                refused.get_or_insert(err);
            }
        }
        first = last + 1;
        size = PART;
    }
}

/// A part of a set that gives nothing to play. A refusal is expected, any other error is
/// worth a look.
fn left_out(target: &str, first: usize, last: usize, err: &SoundcloudError) {
    match err {
        SoundcloudError::Preview
        | SoundcloudError::NoStream
        | SoundcloudError::Drm
        | SoundcloudError::NoResults => {
            debug!("tracks {first} to {last} of {target} have nothing to play: {err}");
        }
        _ => warn!("tracks {first} to {last} of {target} are left out: {err:?}"),
    }
}

/// The end of a set whose last part gave nothing: the reason when no part went out, else
/// nothing more.
fn ended(sent: Option<Playlist>, err: SoundcloudError) -> Result<Found, SoundcloudError> {
    let playlist = sent.ok_or(err)?;
    Ok(Found {
        tracks: Vec::new(),
        playlist: Some(playlist),
    })
}

/// `len` tracks of a set from `first` on, without their formats: reading them takes a
/// request per format and track. So a geo-blocked track of a set is only told when it
/// plays, a DRM one is told by a warning. A track `yt-dlp` could not read is left out.
/// The output of the run that checks the doubtful tracks with their formats comes with
/// them, see `Set::finish`.
async fn read_part(
    yt_dlp: &Path,
    target: &str,
    first: usize,
    len: NonZeroUsize,
) -> Result<(Set, Vec<u8>), SoundcloudError> {
    let last = first + len.get() - 1;
    let mut run = YtDlp::with_warnings(yt_dlp);
    run.command
        .args(NO_FORMATS)
        .args(PRINTING)
        .args(["--print", SET_LINE, "--print", TRACK_LINE])
        .arg("--playlist-items")
        .arg(format!("{first}:{last}"));
    let (stdout, warnings) = match run
        .output_with_warnings(&[target], per_track(len), no_reason)
        .await
    {
        Ok(Printed { stdout, warnings }) => (stdout, warnings),
        // A track it could not read has no line, the others are there.
        Err(RunError::Failed { stdout, stderr, .. }) if !stdout.is_empty() => (stdout, stderr),
        Err(err) => return Err(err.into()),
    };
    let mut set = parse_set(&stdout)?;
    set.protected = drm_protected(&warnings);
    let doubtful = set.doubtful();
    let Some(len) = NonZeroUsize::new(doubtful.len()) else {
        return Ok((set, Vec::new()));
    };
    let targets: Vec<&str> = doubtful.iter().map(String::as_str).collect();
    // Doubtful tracks that were not checked are left out, the rest of the set stays.
    let checked = match with_formats(yt_dlp)
        .output(&targets, per_track(len), no_reason)
        .await
    {
        Ok(lines) | Err(RunError::Failed { stdout: lines, .. }) => lines,
        Err(RunError::Timeout { stdout }) => {
            warn!(
                "checking {len} tracks of a set took too long, the ones not checked are left out"
            );
            stdout
        }
        Err(err) => return Err(err.into()),
    };
    Ok((set, checked))
}

/// For a run over several tracks: a reason in the error output belongs to one of them,
/// not to the whole run.
fn no_reason(_: &str) -> Option<SoundcloudError> {
    None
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

/// The ids of the tracks that the warnings of a run call DRM protected, from lines like
/// `WARNING: [soundcloud] 123: This video is DRM protected`. A line without a valid id
/// counts for no track.
pub(super) fn drm_protected(warnings: &str) -> HashSet<String> {
    warnings
        .lines()
        .filter_map(|line| {
            let (_, named) = line.split_once("] ")?;
            let (id, reason) = named.split_once(": ")?;
            let protected = reason.to_ascii_lowercase().starts_with(DRM_REASON);
            (protected && id.parse::<TrackId>().is_ok()).then(|| id.to_owned())
        })
        .collect()
}

/// A search from a quick run (`--dump-single-json`), told apart by `_type`. Any other
/// `_type` is a `Json` error, an unknown shape is never guessed.
#[derive(Deserialize)]
#[serde(tag = "_type", rename_all = "lowercase")]
enum Search {
    Playlist {
        /// `null` where `yt-dlp` could not read a result.
        entries: Vec<Option<SearchResult>>,
    },
}

#[derive(Deserialize)]
struct SearchResult {
    id: String,
}

/// Where a short link leads.
#[derive(Deserialize)]
struct Expanded {
    #[serde(default)]
    webpage_url: Option<String>,
}

/// A line of a run with `--print`, see `SET_LINE`, `TRACK_LINE` and `CHECKED_LINE`.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Line {
    Set {
        title: Option<String>,
        /// The whole set, its lines are at most the requested part of it.
        count: Option<usize>,
    },
    Track(Entry),
    Checked(Checked),
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    title: String,
    duration: Option<f64>,
    /// From `webpage_url`, see `TRACK_LINE`.
    #[serde(default)]
    page: Option<String>,
}

#[derive(Deserialize)]
struct Checked {
    id: String,
    title: String,
    duration: Option<f64>,
    /// From `webpage_url`, see `CHECKED_LINE`.
    #[serde(default)]
    page: Option<String>,
    /// The ids of the formats.
    formats: Option<Vec<String>>,
}

impl Entry {
    /// SoundCloud gives the length in whole milliseconds, `yt-dlp` divides it by 1000, so
    /// a preview is `PREVIEW_SECONDS` to the millisecond.
    fn may_be_preview(&self) -> bool {
        self.duration
            .is_some_and(|length| (length - PREVIEW_SECONDS).abs() < LENGTH_TOLERANCE)
    }
}

impl Checked {
    /// Whether `STREAM_FORMAT` finds a format, and if not, why.
    fn playable(&self) -> Result<(), SoundcloudError> {
        let streams: Vec<&str> = self
            .formats
            .iter()
            .flatten()
            .map(String::as_str)
            .filter(|id| *id != ORIGINAL_FORMAT)
            .collect();
        if streams.iter().any(|id| !id.contains(PREVIEW_FORMAT)) {
            Ok(())
        } else if streams.is_empty() {
            Err(SoundcloudError::NoStream)
        } else {
            Err(SoundcloudError::Preview)
        }
    }
}

/// The title as the user wrote it, it often holds the artist too. The artist fields are
/// not reliable on SoundCloud, sometimes they hold the user who uploaded it. The id is
/// checked again, the output of `yt-dlp` is not trusted. A page that is not the page of a
/// track is left out, the track plays by its id and is shown without a link.
fn track_ref(
    id: &str,
    title: String,
    duration: Option<f64>,
    page: Option<&str>,
) -> Result<TrackRef, InvalidId> {
    let track = id.parse()?;
    let checked = page.and_then(TrackPage::parse);
    if page.is_some() && checked.is_none() {
        // Without the page, it may hold the secret token of a private track.
        debug!("the page of SoundCloud track {id} is not a track page, it has no link");
    }
    Ok(TrackRef {
        location: Location::Soundcloud {
            id: track,
            page: checked,
        },
        title,
        artist: None,
        duration: length(duration),
    })
}

/// An output of another shape than the run asks for.
fn unexpected() -> SoundcloudError {
    SoundcloudError::Json(serde::de::Error::custom("unexpected yt-dlp output"))
}

/// The lines of a run with `--print`, blank ones skipped.
fn lines(output: &[u8]) -> impl Iterator<Item = Result<Line, SoundcloudError>> {
    output
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .map(|line| serde_json::from_slice(line).map_err(SoundcloudError::Json))
}

/// The link a short link leads to, checked like any other.
pub(super) fn parse_expanded(json: &[u8]) -> Result<SoundcloudLink, SoundcloudError> {
    let expanded: Expanded = serde_json::from_slice(json).map_err(SoundcloudError::Json)?;
    let url = expanded
        .webpage_url
        .and_then(|url| Url::parse(&url).ok())
        .ok_or(LinkError::NotTrackOrSet)?;
    Ok(parse_link(&url)?)
}

/// The results of a search in order.
pub(super) fn parse_search(json: &[u8]) -> Result<Vec<TrackId>, SoundcloudError> {
    let Search::Playlist { entries } =
        serde_json::from_slice(json).map_err(SoundcloudError::Json)?;
    let ids = entries
        .into_iter()
        .flatten()
        .map(|result| result.id.parse())
        .collect::<Result<Vec<TrackId>, _>>()?;
    if ids.is_empty() {
        return Err(SoundcloudError::NoResults);
    }
    Ok(ids)
}

/// A track read with its formats, refused when the bot cannot play it.
pub(super) fn parse_track(output: &[u8]) -> Result<Found, SoundcloudError> {
    match lines(output).next().ok_or_else(unexpected)?? {
        Line::Checked(checked) => {
            checked.playable()?;
            let track = track_ref(
                &checked.id,
                checked.title,
                checked.duration,
                checked.page.as_deref(),
            )?;
            Ok(Found::track(track))
        }
        Line::Set { .. } | Line::Track(_) => Err(unexpected()),
    }
}

pub(super) fn parse_set(output: &[u8]) -> Result<Set, SoundcloudError> {
    let mut set = Set {
        title: String::new(),
        total: None,
        entries: Vec::new(),
        protected: HashSet::new(),
    };
    for line in lines(output) {
        match line? {
            Line::Set { title, count } => {
                set.title = title.unwrap_or_default();
                set.total = count;
            }
            Line::Track(entry) => set.entries.push(entry),
            Line::Checked(_) => return Err(unexpected()),
        }
    }
    Ok(set)
}

/// A set before the tracks of the length of a preview are checked.
pub(super) struct Set {
    title: String,
    total: Option<usize>,
    entries: Vec<Entry>,
    /// The ids of the tracks the run warned are DRM protected, see `drm_protected`.
    protected: HashSet<String>,
}

impl Set {
    /// The tracks to read with their formats before they are added: the ones of the
    /// length of a preview, and the ones with a DRM warning, they may have plain streams
    /// too (see `NO_FORMATS`).
    pub(super) fn doubtful(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .filter(|entry| self.is_doubtful(entry) && seen.insert(entry.id.as_str()))
            .filter_map(|entry| entry.id.parse::<TrackId>().ok())
            .map(TrackId::url)
            .collect()
    }

    fn is_doubtful(&self, entry: &Entry) -> bool {
        entry.may_be_preview() || self.protected.contains(&entry.id)
    }

    /// The tracks in order, without the doubtful ones that `checked` (the lines of a run
    /// with `CHECKED_LINE`) does not show playable. A track missing from it could not be
    /// read, or has only encrypted streams when it had a DRM warning.
    pub(super) fn finish(mut self, checked: &[u8]) -> Result<Found, SoundcloudError> {
        let mut by_id = HashMap::new();
        for line in lines(checked) {
            match line? {
                Line::Checked(checked) => {
                    by_id.insert(checked.id.clone(), checked);
                }
                Line::Set { .. } | Line::Track(_) => return Err(unexpected()),
            }
        }
        let read = self.entries.len();
        let mut refused = None;
        let mut tracks = Vec::with_capacity(read);
        for entry in std::mem::take(&mut self.entries) {
            if self.is_doubtful(&entry) {
                // A set may hold a track more than once.
                match by_id.get(&entry.id).map(Checked::playable) {
                    Some(Ok(())) => {}
                    Some(Err(err)) => {
                        refused.get_or_insert(err);
                        continue;
                    }
                    None if self.protected.contains(&entry.id) => {
                        refused.get_or_insert(SoundcloudError::Drm);
                        continue;
                    }
                    None => continue,
                }
            }
            tracks.push(track_ref(
                &entry.id,
                entry.title,
                entry.duration,
                entry.page.as_deref(),
            )?);
        }
        if tracks.len() < read {
            debug!("{} tracks left out of the set", read - tracks.len());
        }
        if tracks.is_empty() {
            return Err(refused.unwrap_or(SoundcloudError::NoResults));
        }
        Ok(Found {
            tracks,
            playlist: Some(Playlist {
                title: self.title,
                total: self.total,
            }),
        })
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
