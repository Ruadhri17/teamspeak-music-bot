//! What a link leads to: a stream, a file, a `.pls` or `.m3u` playlist of streams, or
//! an HLS playlist (`.m3u8`), see `hls`.

use reqwest::{
    Client,
    header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderMap},
};
use tracing::debug;
use url::Url;

use super::{
    Bitrate, RadioError, chain, hls,
    net::{Answer, client, get, is_web},
    station::{Delivery, Listed, decode, station},
};
use crate::sources::TrackRef;

/// A playlist of a station is a few lines, a bigger one is not a playlist.
const MAX_PLAYLIST: usize = 64 * 1024;
/// Streams of a playlist tried in turn, a station lists a few mirrors.
const MAX_ENTRIES: usize = 5;

/// What an answer holds, told by its `Content-Type`, or by the end of the link when the
/// type says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Stream,
    Playlist(Format),
}

/// The format of a playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Pls,
    M3u,
}

pub(super) fn kind(url: &Url, headers: &HeaderMap) -> Result<Kind, RadioError> {
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match content_type.as_str() {
        "audio/x-scpls" | "application/pls+xml" => return Ok(Kind::Playlist(Format::Pls)),
        "audio/x-mpegurl"
        | "audio/mpegurl"
        | "application/x-mpegurl"
        | "application/vnd.apple.mpegurl" => return Ok(Kind::Playlist(Format::M3u)),
        _ => {}
    }
    let path = url.path().to_ascii_lowercase();
    let generic = matches!(
        content_type.as_str(),
        "" | "text/plain" | "application/octet-stream"
    );
    if generic && path.ends_with(".pls") {
        return Ok(Kind::Playlist(Format::Pls));
    }
    if generic && (path.ends_with(".m3u") || path.ends_with(".m3u8")) {
        return Ok(Kind::Playlist(Format::M3u));
    }
    let icy = headers.keys().any(|name| name.as_str().starts_with("icy-"));
    let audio = content_type.starts_with("audio/") || content_type == "application/ogg";
    if !audio && !icy {
        return Err(RadioError::NotStream);
    }
    // A stream never ends, so it has no length. A file has one.
    if !icy && headers.contains_key(CONTENT_LENGTH) {
        return Err(RadioError::File);
    }
    Ok(Kind::Stream)
}

/// The streams of a playlist in order, at most `MAX_ENTRIES`, relative ones read against
/// `base`. Only `http` and `https`.
pub(super) fn playlist_entries(
    text: &str,
    format: Format,
    base: &Url,
) -> Result<Vec<Url>, RadioError> {
    let text = text.trim_start_matches('\u{feff}');
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let entries: Vec<&str> = match format {
        Format::Pls => lines
            .filter_map(|line| line.split_once('='))
            .filter(|(key, _)| {
                key.trim()
                    .get(..4)
                    .is_some_and(|start| start.eq_ignore_ascii_case("file"))
            })
            .map(|(_, value)| value.trim())
            .collect(),
        Format::M3u => lines.filter(|line| !line.starts_with('#')).collect(),
    };
    let urls: Vec<Url> = entries
        .into_iter()
        .filter_map(|entry| base.join(entry).ok())
        .filter(is_web)
        .take(MAX_ENTRIES)
        .collect();
    if urls.is_empty() {
        Err(RadioError::EmptyPlaylist)
    } else {
        Ok(urls)
    }
}

/// The station at `url`, named after `listed` when it comes from a search. `bitrate`
/// chooses the variant of an HLS station.
pub(super) async fn find(
    url: &Url,
    listed: Option<Listed<'_>>,
    bitrate: Bitrate,
) -> Result<TrackRef, RadioError> {
    let client = client()?;
    let mut answer = get(client, url, true).await?;
    let format = match kind(answer.url(), answer.headers())? {
        Kind::Stream => return station(url.clone(), Delivery::Stream, answer.headers(), listed),
        Kind::Playlist(format) => format,
    };
    let text = read_playlist(&mut answer, format).await?;
    if hls::is_hls(&text) {
        return hls_station(client, url, &answer, &text, listed, bitrate).await;
    }
    let mut failure = RadioError::EmptyPlaylist;
    for entry in playlist_entries(&text, format, answer.url())? {
        match entry_station(client, &entry, listed, bitrate).await {
            Ok(track) => return Ok(track),
            Err(err) => {
                debug!(
                    "a stream of the playlist at {} failed: {}",
                    entry.host_str().unwrap_or_default(),
                    chain(&err)
                );
                failure = err;
            }
        }
    }
    Err(failure)
}

/// The station of one entry of a playlist: a stream, or an HLS playlist. A playlist of
/// other playlists is not followed further.
async fn entry_station(
    client: &Client,
    entry: &Url,
    listed: Option<Listed<'_>>,
    bitrate: Bitrate,
) -> Result<TrackRef, RadioError> {
    let mut answer = get(client, entry, true).await?;
    match kind(answer.url(), answer.headers())? {
        Kind::Stream => station(entry.clone(), Delivery::Stream, answer.headers(), listed),
        Kind::Playlist(Format::M3u) => {
            let text = read_playlist(&mut answer, Format::M3u).await?;
            if hls::is_hls(&text) {
                hls_station(client, entry, &answer, &text, listed, bitrate).await
            } else {
                Err(RadioError::NestedPlaylist)
            }
        }
        Kind::Playlist(Format::Pls) => Err(RadioError::NestedPlaylist),
    }
}

/// The HLS station at `url`, its playlist `text` read from `answer`. Its variant is
/// chosen and its newest file asked for now, the link kept is `url`: the link of a
/// variant may be valid only for a while.
async fn hls_station(
    client: &Client,
    url: &Url,
    answer: &Answer,
    text: &str,
    listed: Option<Listed<'_>>,
    bitrate: Bitrate,
) -> Result<TrackRef, RadioError> {
    let (_, media) = hls::media(client, answer.url().clone(), text, bitrate).await?;
    hls::check(client, &media).await?;
    station(url.clone(), Delivery::Hls, answer.headers(), listed)
}

/// Reads a playlist, up to `MAX_PLAYLIST` bytes, or `hls::MAX_PLAYLIST` for one that may
/// be HLS.
async fn read_playlist(answer: &mut Answer, format: Format) -> Result<String, RadioError> {
    let max = match format {
        Format::Pls => MAX_PLAYLIST,
        Format::M3u => hls::MAX_PLAYLIST,
    };
    let body = answer.body(max).await?.ok_or(RadioError::NotStream)?;
    Ok(decode(&body))
}
