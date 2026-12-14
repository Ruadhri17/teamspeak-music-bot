//! The JSON of `yt-dlp` about a video, a playlist or a search, read into tracks.

use serde::Deserialize;
use tracing::debug;

use super::{
    YoutubeError,
    link::{InvalidId, VideoId},
};
use crate::sources::{Choice, Found, Location, Pick, Playlist, TrackRef, yt_dlp::length};

/// The start of the ID of the playlist YouTube makes for an album. Its entries are the
/// tracks, each from the channel of its artist.
const ALBUM_PLAYLIST_ID: &str = "OLAK5uy_";
/// What YouTube puts before the name in the title of an album playlist.
const ALBUM_TITLE_PREFIXES: [&str; 3] = ["Album - ", "EP - ", "Single - "];

/// The name of an album from the title of its playlist.
fn album_name(title: &str) -> &str {
    ALBUM_TITLE_PREFIXES
        .iter()
        .find_map(|prefix| title.strip_prefix(prefix))
        .unwrap_or(title)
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
pub(super) enum Live {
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
        let id: VideoId = id.parse()?;
        let picture = Some(id.picture());
        Ok(TrackRef {
            location: Location::Youtube(id),
            title,
            artist,
            // A live stream has no end, whatever `yt-dlp` says.
            duration: length(duration).filter(|_| live_status != Some(LiveStatus::IsLive)),
            picture,
        })
    }
}

/// The id is checked again, the output of `yt-dlp` is not trusted.
/// A playlist shape always gives `playlist`, `resolve_with` drops it for a track search.
/// Streams that have not started, and with `Live::Refused` live streams, are left out of a
/// playlist and refused as a video. A playlist of only those gives the refusal of the first.
pub(super) fn parse(json: &[u8], live: Live) -> Result<Found, YoutubeError> {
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

/// The videos of a search for `!search`, each with its channel: it tells an official video
/// from a copy. Refused entries are left out like in a playlist, only refusals give the
/// first one.
pub(super) fn parse_choices(json: &[u8], live: Live) -> Result<Vec<Choice>, YoutubeError> {
    let entries = match serde_json::from_slice(json).map_err(YoutubeError::Json)? {
        Output::Video(entry) => vec![entry],
        Output::Playlist { entries, .. } => entries,
    };
    let mut first_refusal = None;
    let mut choices = Vec::with_capacity(entries.len());
    for entry in entries {
        if let Some(refusal) = entry.refusal(live) {
            debug!("search result {} left out: {refusal}", entry.id);
            first_refusal.get_or_insert(refusal);
            continue;
        }
        let is_live = entry.live_status == Some(LiveStatus::IsLive);
        choices.push(Choice {
            pick: Pick::Youtube(entry.id.parse()?),
            name: entry.title,
            about: entry.channel.filter(|channel| !channel.trim().is_empty()),
            duration: length(entry.duration).filter(|_| !is_live),
        });
    }
    if choices.is_empty() {
        return Err(first_refusal.unwrap_or(YoutubeError::NoResults));
    }
    Ok(choices)
}
