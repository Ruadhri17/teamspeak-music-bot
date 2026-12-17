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
/// What ends the name of the channel YouTube makes for an artist.
const TOPIC_CHANNEL: &str = " - Topic";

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
    /// A playlist, or a `ytsearch` search that is empty when nothing was found.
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
    /// What `yt-dlp` would open the entry with. A single video has none.
    #[serde(default)]
    ie_key: Option<Extractor>,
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

/// `ie_key` of an entry. A search finds channels and playlists too, they have another
/// one than a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
enum Extractor {
    #[serde(rename = "Youtube")]
    Video,
    #[serde(other)]
    Other,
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
    /// Whether it is a video, not a channel or a playlist found by a search.
    fn is_video(&self) -> bool {
        self.ie_key != Some(Extractor::Other)
    }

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
            ie_key: _,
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
            location: Location::Youtube {
                id,
                prefetched: None,
            },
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
/// Channels and playlists among the entries of a search are left out.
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
            let entries = videos(entries);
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

/// The entries that are videos. A search finds channels and playlists too.
fn videos(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.retain(|entry| {
        let video = entry.is_video();
        if !video {
            debug!("entry {} left out: not a video", entry.id);
        }
        video
    });
    entries
}

/// The videos of a search for `!search`, each with its channel: it tells an official video
/// from a copy. Refused entries are left out like in a playlist, only refusals give the
/// first one. Channels and playlists are left out.
pub(super) fn parse_choices(json: &[u8], live: Live) -> Result<Vec<Choice>, YoutubeError> {
    let entries = match serde_json::from_slice(json).map_err(YoutubeError::Json)? {
        Output::Video(entry) => vec![entry],
        Output::Playlist { entries, .. } => videos(entries),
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
            songs: None,
        });
    }
    if choices.is_empty() {
        return Err(first_refusal.unwrap_or(YoutubeError::NoResults));
    }
    Ok(choices)
}

/// One album of the run of `search_albums`, see `parse_albums`.
#[derive(Deserialize)]
struct Album {
    id: String,
    #[serde(default)]
    title: Option<String>,
    /// All its songs, `entries` holds only the first.
    #[serde(default)]
    playlist_count: Option<usize>,
    #[serde(default)]
    entries: Vec<AlbumSong>,
}

#[derive(Deserialize)]
struct AlbumSong {
    #[serde(default)]
    channel: Option<String>,
}

/// The albums of `search_albums` for `!search`, one JSON per line, each with its artist:
/// the channel of its first song. `null` (an album `yt-dlp` could not read), a playlist
/// of anything but an album and an album without a title are left out.
pub(super) fn parse_albums(lines: &[u8]) -> Result<Vec<Choice>, YoutubeError> {
    let mut choices = Vec::new();
    let lines = lines
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.trim_ascii().is_empty());
    for line in lines {
        let album: Option<Album> = serde_json::from_slice(line).map_err(YoutubeError::Json)?;
        let Some(Album {
            id,
            title,
            playlist_count,
            entries,
        }) = album
        else {
            debug!("album result left out: yt-dlp could not read it");
            continue;
        };
        if !id.starts_with(ALBUM_PLAYLIST_ID) {
            debug!("album result {id} left out: not the playlist of an album");
            continue;
        }
        let Some(title) = title.filter(|title| !title.trim().is_empty()) else {
            debug!("album result {id} left out: it has no title");
            continue;
        };
        let artist = entries
            .into_iter()
            .next()
            .and_then(|song| song.channel)
            .map(|channel| {
                let artist = channel.strip_suffix(TOPIC_CHANNEL).unwrap_or(&channel);
                artist.trim().to_owned()
            })
            .filter(|artist| !artist.is_empty());
        choices.push(Choice {
            name: album_name(&title).to_owned(),
            about: artist,
            duration: None,
            songs: playlist_count,
            pick: Pick::YoutubeList(id.parse()?),
        });
    }
    Ok(choices)
}
