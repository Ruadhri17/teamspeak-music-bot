//! Albums and playlists found by a phrase. For `!play` the search gives the ID of a list,
//! which is then opened like a link. For `!search` the results are listed, a playlist by
//! its title and channel, an album by what a second run reads of it.

use std::{num::NonZeroUsize, path::Path};

use serde::Deserialize;
use tracing::{debug, warn};
use url::Url;

use super::{
    Clients, YoutubeError,
    link::{MIX_ID, PlaylistId, is_id},
    lookup, lookup_each,
    output::parse_albums,
};
use crate::{
    config::YoutubeConfig,
    sources::{Choice, Pick},
};

const YT_SEARCH_URL: &str = "https://www.youtube.com/results";
/// The `sp` of a YouTube search that finds only playlists.
const YT_PLAYLISTS_FILTER: &str = "EgIQAw==";
const YTM_SEARCH_URL: &str = "https://music.youtube.com/search";
const YTM_BROWSE_URL: &str = "https://music.youtube.com/browse/";
/// How many results of an album or playlist search are read, the first usable one wins.
const SEARCH_RESULTS: NonZeroUsize = NonZeroUsize::new(5).expect("not zero");
/// The start of the ID of a channel. A search for playlists finds channels too.
const CHANNEL_ID: &str = "UC";
/// The start of the ID of an album on YouTube Music, it opens as the album's playlist.
const ALBUM_BROWSE_ID: &str = "MPREb_";
/// What `!search` reads of each album: its name, its song count and the artist of its
/// first song.
const ALBUM_SONGS_READ: NonZeroUsize = NonZeroUsize::MIN;

/// What `search_list` looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListSearch {
    Album,
    Playlist,
}

/// The URL of the first album or playlist a search for `phrase` finds. Mixes are skipped,
/// see `LinkError::MixNotSupported`.
pub(super) async fn search_list(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    phrase: &str,
    kind: ListSearch,
    clients: Clients,
) -> Result<String, YoutubeError> {
    search_results(yt_dlp, config, phrase, kind, SEARCH_RESULTS, clients)
        .await?
        .iter()
        .find_map(|result| list_url(&result.id, kind))
        .ok_or(YoutubeError::NoResults)
}

/// Up to `count` playlists a search for `phrase` finds, each with its channel, for
/// `!search`. Mixes, channels and results without a title are left out.
pub(super) async fn search_playlists(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    phrase: &str,
    count: NonZeroUsize,
    clients: Clients,
) -> Result<Vec<Choice>, YoutubeError> {
    let results =
        search_results(yt_dlp, config, phrase, ListSearch::Playlist, count, clients).await?;
    let choices: Vec<Choice> = results
        .into_iter()
        .filter_map(|result| {
            let Some(id) = playlist_id(&result.id) else {
                debug!(
                    "playlist result {} left out: a mix, a channel or not a playlist",
                    result.id
                );
                return None;
            };
            let Some(title) = result.title.filter(|title| !title.trim().is_empty()) else {
                debug!("playlist result {} left out, it has no title", result.id);
                return None;
            };
            Some(Choice {
                name: title,
                about: result.channel.filter(|channel| !channel.trim().is_empty()),
                duration: None,
                songs: None,
                pick: Pick::YoutubeList(id),
            })
        })
        .collect();
    if choices.is_empty() {
        return Err(YoutubeError::NoResults);
    }
    Ok(choices)
}

/// Up to `count` albums a search for `phrase` finds on YouTube Music, for `!search`. The
/// search gives only their IDs, a second run over all of them reads their names, artists
/// and song counts. An album that run could not read is left out.
pub(super) async fn search_albums(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    phrase: &str,
    count: NonZeroUsize,
    clients: Clients,
) -> Result<Vec<Choice>, YoutubeError> {
    let results = search_results(yt_dlp, config, phrase, ListSearch::Album, count, clients).await?;
    let albums: Vec<String> = results
        .iter()
        .filter_map(|result| list_url(&result.id, ListSearch::Album))
        .collect();
    if albums.is_empty() {
        // A change on YouTube would make every album search find nothing.
        if let Some(first) = results.first() {
            warn!(
                "the album search found {} results, none of them an album, the first is {}",
                results.len(),
                first.id
            );
        }
        return Err(YoutubeError::NoResults);
    }
    let targets: Vec<&str> = albums.iter().map(String::as_str).collect();
    let lines = lookup_each(yt_dlp, config, &targets, ALBUM_SONGS_READ, clients).await?;
    let choices = parse_albums(&lines)?;
    if choices.is_empty() {
        warn!("none of the {} albums found could be read", albums.len());
        return Err(YoutubeError::NoResults);
    }
    Ok(choices)
}

/// The first `count` results of a search for `phrase`.
async fn search_results(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    phrase: &str,
    kind: ListSearch,
    count: NonZeroUsize,
    clients: Clients,
) -> Result<Vec<SearchResult>, YoutubeError> {
    let search = search_url(phrase, kind);
    let json = lookup(
        yt_dlp,
        config,
        search.as_str(),
        Some(1..=count.get()),
        clients,
    )
    .await?;
    let results: SearchResults = serde_json::from_slice(&json).map_err(YoutubeError::Json)?;
    Ok(results.entries)
}

/// A YouTube search for playlists, or a YouTube Music search for albums.
fn search_url(phrase: &str, kind: ListSearch) -> Url {
    match kind {
        ListSearch::Album => {
            let mut url = Url::parse_with_params(YTM_SEARCH_URL, [("q", phrase)])
                .expect("a valid constant URL");
            url.set_fragment(Some("albums"));
            url
        }
        ListSearch::Playlist => Url::parse_with_params(
            YT_SEARCH_URL,
            [("search_query", phrase), ("sp", YT_PLAYLISTS_FILTER)],
        )
        .expect("a valid constant URL"),
    }
}

/// The URL to open for the ID of a search result, `None` for an ID of another kind. The ID
/// is checked like any other, the output of `yt-dlp` is not trusted.
fn list_url(id: &str, kind: ListSearch) -> Option<String> {
    match kind {
        ListSearch::Album => (id.starts_with(ALBUM_BROWSE_ID) && is_id(id, 2..=64))
            .then(|| format!("{YTM_BROWSE_URL}{id}")),
        ListSearch::Playlist => playlist_id(id).map(|id| id.url()),
    }
}

/// The playlist of a search result, `None` for a mix, a channel or an ID of another kind.
/// A channel has the same `ie_key` as a playlist, only its ID tells them apart.
fn playlist_id(id: &str) -> Option<PlaylistId> {
    if id.starts_with(MIX_ID) || id.starts_with(CHANNEL_ID) {
        return None;
    }
    id.parse().ok()
}

/// The results of an album or playlist search, see `search_list`.
#[derive(Deserialize)]
struct SearchResults {
    #[serde(default)]
    entries: Vec<SearchResult>,
}

/// Albums have only the ID, playlists their title and channel too.
#[derive(Deserialize)]
struct SearchResult {
    id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    channel: Option<String>,
}
