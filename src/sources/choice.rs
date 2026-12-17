//! `!search` and `!pick`: several results of a phrase to choose from, then the chosen one
//! looked up like a link of `!play`, so it is checked like any other track, album or
//! playlist.

use std::{num::NonZeroUsize, time::Duration};

use url::Url;

use super::{
    Early, Found, QueryType, SearchKind, radio, soundcloud,
    soundcloud::TrackId,
    told, youtube,
    youtube::{PlaylistId, VideoId},
};
use crate::config::{Config, SourceKind};

/// One result of `!search`, shown on the chat and played by `!pick`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The title as the source gives it, or the name of a station.
    pub name: String,
    /// Who uploaded it, the artist of an album, the channel of a playlist, or the format
    /// of a station.
    pub about: Option<String>,
    /// How long it plays, `None` for a live stream, a station and a list.
    pub duration: Option<Duration>,
    /// How many songs an album has, `None` for anything else.
    pub songs: Option<usize>,
    pub pick: Pick,
}

/// What `!pick` looks up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Youtube(VideoId),
    /// A YouTube Music album or a YouTube playlist, opened like its link.
    YoutubeList(PlaylistId),
    Soundcloud(TrackId),
    Radio(radio::Candidate),
}

const NOT_SEARCHABLE: &str = "!search looks only on YouTube, on SoundCloud and for radio stations";
/// `yt-dlp` searches only the tracks of SoundCloud.
const NO_LISTS: &str = "!search finds albums and playlists only on YouTube";

/// Why `!search` cannot look for `kind` in `source`, `None` when it can. Safe to show on
/// the chat.
pub fn cannot_search(source: SourceKind, kind: SearchKind) -> Option<&'static str> {
    match (source, kind) {
        (SourceKind::Twitch | SourceKind::Local, _) => Some(NOT_SEARCHABLE),
        (SourceKind::Youtube, _) | (_, SearchKind::Track) => None,
        (SourceKind::Soundcloud | SourceKind::Radio, SearchKind::Album | SearchKind::Playlist) => {
            Some(NO_LISTS)
        }
    }
}

/// Up to `count` results of a search for `phrase` in `source`, tracks or stations, or the
/// albums or playlists of YouTube. `Err` is safe to show on the chat.
pub async fn search(
    config: &Config,
    phrase: &str,
    source: SourceKind,
    kind: SearchKind,
    count: NonZeroUsize,
) -> Result<Vec<Choice>, String> {
    if let Some(refusal) = cannot_search(source, kind) {
        return Err(refusal.to_string());
    }
    let yt_dlp = &config.paths.yt_dlp_path;
    match source {
        SourceKind::Youtube => {
            youtube::search(yt_dlp, &config.sources.youtube, phrase, kind, count)
                .await
                .map_err(|err| told(&err))
        }
        SourceKind::Soundcloud => soundcloud::search_choices(yt_dlp, phrase, count)
            .await
            .map_err(|err| told(&err)),
        SourceKind::Radio => {
            let stations = radio::search(phrase, count)
                .await
                .map_err(|err| err.to_string())?;
            Ok(stations
                .into_iter()
                .map(|(station, format)| Choice {
                    name: station.name().to_owned(),
                    about: format,
                    duration: None,
                    songs: None,
                    pick: Pick::Radio(station),
                })
                .collect())
        }
        SourceKind::Twitch | SourceKind::Local => Err(NOT_SEARCHABLE.to_string()),
    }
}

/// The tracks of a result of `!search`, looked up again with every check of `!play`.
/// A long YouTube list sends its first part to `early`, like on `!play`. `Err` is safe to
/// show on the chat.
pub async fn pick(config: &Config, pick: &Pick, early: Option<Early<'_>>) -> Result<Found, String> {
    let yt_dlp = &config.paths.yt_dlp_path;
    let sources = &config.sources;
    let youtube_link = async |link: String| {
        let link = Url::parse(&link).expect("a valid YouTube URL");
        youtube::resolve(
            yt_dlp,
            &sources.youtube,
            &QueryType::Link(link),
            SearchKind::Track,
            sources.max_playlist_len,
            early,
        )
        .await
        .map_err(|err| told(&err))
    };
    match pick {
        Pick::Youtube(id) => youtube_link(id.url()).await,
        Pick::YoutubeList(id) => youtube_link(id.url()).await,
        Pick::Soundcloud(id) => soundcloud::pick(yt_dlp, *id)
            .await
            .map_err(|err| told(&err)),
        Pick::Radio(station) => radio::pick(station, config.audio.bitrate)
            .await
            .map_err(|err| err.to_string()),
    }
}
