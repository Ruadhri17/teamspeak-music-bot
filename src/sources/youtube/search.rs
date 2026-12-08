//! Albums and playlists found by a phrase: the search gives the ID of a list, which is
//! then opened like a link.

use std::{num::NonZeroUsize, path::Path};

use serde::Deserialize;
use url::Url;

use super::{
    Clients, YoutubeError,
    link::{MIX_ID, PlaylistId, is_id},
    lookup,
};
use crate::config::YoutubeConfig;

const YT_SEARCH_URL: &str = "https://www.youtube.com/results";
/// The `sp` of a YouTube search that finds only playlists.
const YT_PLAYLISTS_FILTER: &str = "EgIQAw==";
const YTM_SEARCH_URL: &str = "https://music.youtube.com/search";
const YTM_BROWSE_URL: &str = "https://music.youtube.com/browse/";
/// How many results of an album or playlist search are read, the first usable one wins.
const SEARCH_RESULTS: NonZeroUsize = NonZeroUsize::new(5).expect("not zero");
/// The start of the ID of an album on YouTube Music, it opens as the album's playlist.
const ALBUM_BROWSE_ID: &str = "MPREb_";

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
    let search = search_url(phrase, kind);
    let json = lookup(
        yt_dlp,
        config,
        search.as_str(),
        Some(SEARCH_RESULTS),
        clients,
    )
    .await?;
    let results: SearchResults = serde_json::from_slice(&json).map_err(YoutubeError::Json)?;
    results
        .entries
        .iter()
        .find_map(|result| list_url(&result.id, kind))
        .ok_or(YoutubeError::NoResults)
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
        ListSearch::Playlist if id.starts_with(MIX_ID) => None,
        ListSearch::Playlist => id.parse::<PlaylistId>().ok().map(|id| id.url()),
    }
}

/// The results of an album or playlist search, see `search_list`.
#[derive(Deserialize)]
struct SearchResults {
    #[serde(default)]
    entries: Vec<SearchResult>,
}

#[derive(Deserialize)]
struct SearchResult {
    id: String,
}
