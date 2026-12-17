//! What `yt-dlp` prints about a track, a set, a search or a short link, read into tracks.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use tracing::debug;
use url::Url;

use super::{
    SoundcloudError,
    link::{InvalidId, LinkError, SoundcloudLink, TrackId, TrackPage, parse_link},
};
use crate::sources::{
    Choice, Found, Location, Pick, Playlist, TrackRef, picture_link, yt_dlp::length,
};

/// The length SoundCloud gives a Go+ track it plays only as a preview. A track of a set
/// this long is checked with its formats, a real track may be this long too.
const PREVIEW_SECONDS: f64 = 30.0;
/// Lengths closer than this are the same, a length is never compared with `==`.
const LENGTH_TOLERANCE: f64 = 0.001;
/// The format of the original upload, see `STREAM_FORMAT`.
const ORIGINAL_FORMAT: &str = "download";
/// What the id of a preview format holds, see `STREAM_FORMAT`.
const PREVIEW_FORMAT: &str = "preview";
/// The set itself, printed after its tracks, see `Line::Set`.
pub(super) const SET_LINE: &str =
    r#"playlist:{"kind": "set", "title": %(title)j, "count": %(playlist_count)j}"#;
/// A track of a set without its formats, see `Line::Track`.
pub(super) const TRACK_LINE: &str = r#"{"kind": "track", "id": %(id)j, "title": %(title)j, "duration": %(duration)j, "page": %(webpage_url)j, "picture": %(thumbnail)j}"#;
/// A track with its formats, see `Line::Checked`.
pub(super) const CHECKED_LINE: &str = r#"{"kind": "checked", "id": %(id)j, "title": %(title)j, "duration": %(duration)j, "page": %(webpage_url)j, "picture": %(thumbnail)j, "formats": %(formats.:.format_id)j}"#;
/// The end of the name of an artwork as uploaded, see `picture`.
const ORIGINAL_ARTWORK: &str = "-original.";
/// The end of the name of the JPEG of 500x500 pixels SoundCloud makes of every artwork.
const SMALL_ARTWORK: &str = "-t500x500.jpg";
/// What `yt-dlp` says of a track with an encrypted stream and no other format, in
/// lowercase. Without `NO_FORMATS` only a track whose streams are all encrypted.
const DRM_REASON: &str = "this video is drm protected";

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
    /// For `!search`, a result without one is left out, see `parse_choices`.
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    uploader: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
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
    /// From `thumbnail`, the artwork of the track or of its uploader.
    #[serde(default)]
    picture: Option<String>,
}

#[derive(Deserialize)]
struct Checked {
    id: String,
    title: String,
    duration: Option<f64>,
    /// From `webpage_url`, see `CHECKED_LINE`.
    #[serde(default)]
    page: Option<String>,
    /// From `thumbnail`, like `Entry::picture`.
    #[serde(default)]
    picture: Option<String>,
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
    /// The track, refused when the bot cannot play it.
    fn found(self) -> Result<Found, SoundcloudError> {
        self.playable()?;
        let track = track_ref(
            &self.id,
            self.title,
            self.duration,
            self.page.as_deref(),
            self.picture.as_deref(),
        )?;
        Ok(Found::track(track))
    }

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
    picture: Option<&str>,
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
        picture: picture.and_then(small_picture),
    })
}

/// The picture of a track. `yt-dlp` gives the artwork as uploaded, often megabytes, the
/// JPEG of 500x500 pixels SoundCloud makes of it is tens of times smaller.
fn small_picture(text: &str) -> Option<Url> {
    let mut url = picture_link(text)?;
    let path = url.path();
    if let Some(start) = path.rfind(ORIGINAL_ARTWORK)
        && !path[start..].contains('/')
    {
        let small = format!("{}{SMALL_ARTWORK}", &path[..start]);
        url.set_path(&small);
    }
    Some(url)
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

/// The results of a search for `!search`, in order, each with who uploaded it. A result
/// without a title is left out, there would be nothing to show.
pub(super) fn parse_choices(json: &[u8]) -> Result<Vec<Choice>, SoundcloudError> {
    let Search::Playlist { entries } =
        serde_json::from_slice(json).map_err(SoundcloudError::Json)?;
    let mut choices = Vec::with_capacity(entries.len());
    for result in entries.into_iter().flatten() {
        let Some(title) = result.title.filter(|title| !title.trim().is_empty()) else {
            debug!("search result {} left out, it has no title", result.id);
            continue;
        };
        choices.push(Choice {
            pick: Pick::Soundcloud(result.id.parse()?),
            name: title,
            about: result
                .uploader
                .filter(|uploader| !uploader.trim().is_empty()),
            duration: length(result.duration),
            songs: None,
        });
    }
    if choices.is_empty() {
        return Err(SoundcloudError::NoResults);
    }
    Ok(choices)
}

/// A track read with its formats, refused when the bot cannot play it.
pub(super) fn parse_track(output: &[u8]) -> Result<Found, SoundcloudError> {
    match lines(output).next().ok_or_else(unexpected)?? {
        Line::Checked(checked) => checked.found(),
        Line::Set { .. } | Line::Track(_) => Err(unexpected()),
    }
}

/// The first of the results of a search the bot can play, from a run that printed each
/// with its formats. With none, the refusal of the first one, `NoResults` without lines.
pub(super) fn parse_first_playable(output: &[u8]) -> Result<Found, SoundcloudError> {
    let mut refused = None;
    for line in lines(output) {
        let Line::Checked(checked) = line? else {
            return Err(unexpected());
        };
        match checked.found() {
            Ok(found) => return Ok(found),
            Err(err @ (SoundcloudError::Preview | SoundcloudError::NoStream)) => {
                refused.get_or_insert(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(refused.unwrap_or(SoundcloudError::NoResults))
}

/// A set from the lines of a run and the warnings it gave, see `drm_protected`.
pub(super) fn parse_set(output: &[u8], warnings: &str) -> Result<Set, SoundcloudError> {
    let mut set = Set {
        title: String::new(),
        total: None,
        entries: Vec::new(),
        protected: drm_protected(warnings),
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
    /// Whether tracks may follow track `last`. Without a count, a part that still lists
    /// tracks may have more after it.
    pub(super) fn may_go_on(&self, last: usize) -> bool {
        match self.total {
            Some(total) => last < total,
            None => !self.entries.is_empty(),
        }
    }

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
                entry.picture.as_deref(),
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
