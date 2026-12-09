//! `!search` and `!pick`: several results of a phrase to choose from, then the chosen one
//! looked up like a link of `!play`, so it is checked like any other track.

use std::{num::NonZeroUsize, time::Duration};

use url::Url;

use super::{
    Found, QueryType, SearchKind, radio, soundcloud, soundcloud::TrackId, told, youtube,
    youtube::VideoId,
};
use crate::config::{Config, SourceKind};

/// One result of `!search`, shown on the chat and played by `!pick`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The title as the source gives it, or the name of a station.
    pub name: String,
    /// Who uploaded it, or the format of a station.
    pub about: Option<String>,
    /// How long it plays, `None` for a live stream and a station.
    pub duration: Option<Duration>,
    pub pick: Pick,
}

/// What `!pick` looks up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Youtube(VideoId),
    Soundcloud(TrackId),
    Radio(radio::Candidate),
}

const NOT_SEARCHABLE: &str = "!search looks only on YouTube, on SoundCloud and for radio stations";

/// Why `!search` cannot look in `source`, `None` when it can. Safe to show on the chat.
pub fn cannot_search(source: SourceKind) -> Option<&'static str> {
    match source {
        SourceKind::Youtube | SourceKind::Soundcloud | SourceKind::Radio => None,
        SourceKind::Tidal | SourceKind::Spotify | SourceKind::Twitch | SourceKind::Local => {
            Some(NOT_SEARCHABLE)
        }
    }
}

/// Up to `count` results of a search for `phrase` in `source`. `Err` is safe to show on
/// the chat.
pub async fn search(
    config: &Config,
    phrase: &str,
    source: SourceKind,
    count: NonZeroUsize,
) -> Result<Vec<Choice>, String> {
    let yt_dlp = &config.paths.yt_dlp_path;
    match source {
        SourceKind::Youtube => youtube::search(yt_dlp, &config.sources.youtube, phrase, count)
            .await
            .map_err(|err| told(&err)),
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
                    pick: Pick::Radio(station),
                })
                .collect())
        }
        SourceKind::Tidal | SourceKind::Spotify | SourceKind::Twitch | SourceKind::Local => {
            Err(NOT_SEARCHABLE.to_string())
        }
    }
}

/// The track of a result of `!search`, looked up again with every check of `!play`.
/// `Err` is safe to show on the chat.
pub async fn pick(config: &Config, pick: &Pick) -> Result<Found, String> {
    let yt_dlp = &config.paths.yt_dlp_path;
    let sources = &config.sources;
    match pick {
        Pick::Youtube(id) => {
            let link = Url::parse(&id.url()).expect("a valid video URL");
            youtube::resolve(
                yt_dlp,
                &sources.youtube,
                &QueryType::Link(link),
                SearchKind::Track,
                sources.max_playlist_len,
            )
            .await
            .map_err(|err| told(&err))
        }
        Pick::Soundcloud(id) => soundcloud::pick(yt_dlp, *id)
            .await
            .map_err(|err| told(&err)),
        Pick::Radio(station) => radio::pick(station, config.audio.bitrate)
            .await
            .map_err(|err| err.to_string()),
    }
}
