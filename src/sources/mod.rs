//! Music sources.
//!
//! - `TrackRef`: a song in the queue, resolved on `!song add` and opened right before playing
//! - TODO: common `Source` interface: resolve a link, search (track/album/playlist), open a stream
//! - `parse_query`: link or search phrase, links checked against each source allow-list of hosts
//! - `link_source`: the source a link belongs to, chosen by its host
//! - `music_dir`: the folder of the local source, used for lookups and for opening tracks
//! - `cookies`: the YouTube cookies, a private copy for each `yt-dlp` run

pub mod cookies;
pub mod local;
mod soundcloud;
mod spotify;
pub mod youtube;
mod yt_dlp;

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use url::Url;
use youtube::VideoId;

use crate::config::{SourceKind, SourcesConfig};

/// A song in the queue or playing. Holds no open file or stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRef {
    pub location: Location,
    /// The name of the track alone when `artist` is known, otherwise the whole title as
    /// the source gives it, which often holds the artist too.
    pub title: String,
    /// The performers, joined with `, `, when the source knows them.
    pub artist: Option<String>,
}

impl TrackRef {
    /// How the song is shown: `!song current`, `!queue show` and `{song}` in events.
    /// `artist - title` when the artist is known, otherwise the title.
    pub fn display_name(&self) -> Cow<'_, str> {
        match &self.artist {
            Some(artist) => Cow::Owned(format!("{artist} - {}", self.title)),
            None => Cow::Borrowed(&self.title),
        }
    }
}

/// What a lookup found: one track, or the tracks of a playlist in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Never empty.
    pub tracks: Vec<TrackRef>,
    /// `Some` when the query was a playlist.
    pub playlist: Option<Playlist>,
}

impl Found {
    pub fn track(track: TrackRef) -> Self {
        Self {
            tracks: vec![track],
            playlist: None,
        }
    }
}

/// A playlist the tracks of a `Found` come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub title: String,
    /// Videos in the whole playlist, also those over `max_playlist_len`. `None` when unknown.
    pub total: Option<usize>,
}

/// Where a track comes from, one variant per source with its own identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// Relative to `music_dir`, checked again when opened.
    Local(PathBuf),
    /// Any file on the disk. Only from the config (event sounds), never from the chat,
    /// which is limited to `Local`.
    File(PathBuf),

    Youtube(VideoId),
    // TODO: Tidal, Spotify, Soundcloud with their own IDs.
}

impl Location {
    /// The source for `{source}` in events.
    pub fn source_name(&self) -> &'static str {
        match self {
            Location::Local(_) => "local file",
            Location::File(_) => "file",
            Location::Youtube(_) => "YouTube",
        }
    }
}

/// What a search phrase looks for. Links carry their own type.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    #[default]
    Track,
    /// The whole album, in its original order.
    Album,
    /// A public playlist, in its original order.
    Playlist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryType {
    Link(Url),
    Phrase(String),
}

/// Tells a link from a search phrase. Expects trimmed text with BBCode already removed.
///
/// A link without a scheme only counts for a known host.
/// A link with a scheme stays a link even for an unknown host, resolving rejects it later.
pub fn parse_query(query: &str) -> QueryType {
    if query.contains(char::is_whitespace) {
        return QueryType::Phrase(query.to_owned());
    }
    let url = match Url::parse(query) {
        Ok(url) => Some(url).filter(|url| matches!(url.scheme(), "http" | "https")),
        Err(url::ParseError::RelativeUrlWithoutBase) => Url::parse(&format!("https://{query}"))
            .ok()
            .filter(|url| link_source(url).is_some()),
        Err(_) => None,
    };
    match url {
        Some(url) => QueryType::Link(url),
        None => QueryType::Phrase(query.to_owned()),
    }
}

/// The folder of the local source. `None` in the config means the source is disabled,
/// the error is safe to show on the chat.
pub fn music_dir(sources: &SourcesConfig) -> Result<&Path, String> {
    sources
        .local
        .music_dir
        .as_deref()
        .ok_or_else(|| "the local source is disabled".to_string())
}

/// The source a link belongs to by its host, compared exactly. `None` for a host no
/// source knows.
pub fn link_source(url: &Url) -> Option<SourceKind> {
    url.host_str()
        .filter(|host| youtube::HOSTS.contains(host))
        .map(|_| SourceKind::Youtube)
}

#[cfg(test)]
mod tests;
