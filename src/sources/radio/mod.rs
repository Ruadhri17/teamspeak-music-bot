//! `radio` source: internet radio streams (Icecast, Shoutcast) by their links. The bot
//! fetches them itself over HTTP, no helper program runs.
//!
//! - Any `http` or `https` link of a host no other source knows comes here.
//! - A link may point to the stream or to a `.pls` or `.m3u` playlist of it, the first
//!   stream of the playlist that answers plays, see `link`.
//! - HLS (`.m3u8`) plays too, the bot fetches its files itself, see `hls`.
//! - Links come from anyone on the chat, so only public addresses that are not the bot's
//!   own are reached, see `net`. A link to the network of the bot (a router page, a
//!   local service, a service of its own host) is refused, also after a redirect.
//! - A link may hold a token (`?token=`). Only the host of a link reaches the log, its
//!   path and query never do, and the chat links to the page of the station instead, see
//!   `station`.
//! - The song the station plays now comes from the metadata of the stream
//!   (`StreamTitle`), when the station sends it, see `metadata`.
//! - A stream plays until the station ends it or the connection drops, then the queue
//!   moves on. A stream not heard for a while (a pause) is let go, and fetched again
//!   when it is heard again, see `stream`.
//! - A search phrase finds a station by its name in the directories of `search`. Their
//!   links are checked like links on the chat.
//! - The pictures of songs for the avatar are fetched the same way, see `picture`.

mod hls;
mod link;
mod metadata;
mod net;
mod search;
mod station;
mod stream;
#[cfg(test)]
pub(crate) mod tests;

use std::{error::Error, num::NonZeroUsize, time::Duration};

use tokio::time::timeout;
use tracing::{debug, warn};
use url::Url;

use crate::{
    config::Bitrate,
    sources::{Found, QueryType, SearchKind, TrackRef},
};
use link::find;

pub use metadata::NowPlaying;
#[cfg(test)]
pub(crate) use net::TEST_PORTS;
pub use search::Candidate;
pub use station::Station;
pub use stream::open;

type BoxError = Box<dyn Error + Send + Sync>;

#[cfg(test)]
thread_local! {
    /// Whether the radios on this thread wait as long as the bot, see `use_real_timeouts`.
    static REAL_LIMITS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Radios reached from this thread from now on wait as long as the bot. For the tests
/// that reach real servers, the others keep the short limits so a stalled server is quick.
#[cfg(test)]
fn use_real_timeouts() {
    REAL_LIMITS.set(true);
}

/// A time limit of the bot, and a short one for the tests of a stalled server.
#[derive(Debug, Clone, Copy)]
struct Limit {
    test: Duration,
    real: Duration,
}

impl Limit {
    fn get(self) -> Duration {
        if cfg!(test) && !real_limits() {
            self.test
        } else {
            self.real
        }
    }
}

fn real_limits() -> bool {
    #[cfg(test)]
    return REAL_LIMITS.get();
    #[cfg(not(test))]
    true
}

/// How long a whole lookup may take, playlist and redirects included. Results of the
/// lookups keep the order of the commands, a lookup that never ends would hold back
/// every later one.
const LOOKUP_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(3),
    real: Duration::from_secs(30),
};

/// The largest picture fetched, an artwork as uploaded is a few MB at most.
const MAX_PICTURE: usize = 10 * 1024 * 1024;
/// How long fetching a picture may take in all, redirects included.
const PICTURE_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(3),
    real: Duration::from_secs(30),
};

/// Messages go to the chat, so they never contain a link or server output.
/// Details stay in `source()` for the log.
#[derive(Debug, thiserror::Error)]
pub enum RadioError {
    #[error("the radio search finds stations, not albums or playlists")]
    NoAlbums,
    #[error("no radio station found")]
    NoStation,
    #[error("the radio search is not available, try again later")]
    Search(#[source] BoxError),
    /// Why the last station failed, in the log. A link it holds was not the user's.
    #[error("none of the radio stations found plays now")]
    NotPlaying(#[source] Box<RadioError>),
    /// Why its last link failed, in the log. The links came from a directory.
    #[error("this radio station does not play now")]
    PickedNotPlaying(#[source] Box<RadioError>),
    #[error("this link points to a private network")]
    Private,
    #[error("cannot reach the radio")]
    Connect(#[source] reqwest::Error),
    #[error("the radio did not answer in time")]
    Timeout,
    #[error("the radio answered with status {0}")]
    Status(u16),
    #[error("the radio answered in a way the bot cannot read")]
    BadAnswer,
    #[error("the radio link redirects too many times")]
    Redirects,
    #[error("the radio link redirects somewhere the bot cannot follow")]
    BadRedirect,
    #[error("this link is not from a supported site or a radio stream")]
    NotStream,
    #[error("this link is an audio file, not a radio stream")]
    File,
    #[error("this kind of HLS radio stream is not supported yet")]
    Hls,
    #[error("this radio stream is encrypted, the bot cannot play it")]
    Encrypted,
    #[error("the radio playlist has no stream")]
    EmptyPlaylist,
    #[error("the radio playlist points to another playlist")]
    NestedPlaylist,
    #[error("the radio sends metadata the bot cannot read")]
    BadMetadata,
    #[error("the radio stopped sending")]
    Stalled,
    #[error("the radio connection dropped")]
    Dropped(#[source] reqwest::Error),
    #[error("the radio ended its stream")]
    Ended,
    #[error("the radio cannot start here, see the log")]
    Setup,
}

impl RadioError {
    /// A failure of the station or the network, worth a warning. The others are links
    /// that are not a radio, said on the chat already.
    fn is_failure(&self) -> bool {
        matches!(
            self,
            RadioError::Connect(_)
                | RadioError::Timeout
                | RadioError::Status(_)
                | RadioError::BadAnswer
                | RadioError::Stalled
                | RadioError::Dropped(_)
                | RadioError::Ended
                | RadioError::Search(_)
                | RadioError::NotPlaying(_)
                | RadioError::PickedNotPlaying(_)
                | RadioError::Setup
        )
    }
}

/// The station of a link, or the one a search phrase finds, by the headers of its stream:
/// the stream itself is not read. A failure is logged with its causes and the host of the
/// link only.
pub async fn resolve(
    query: &QueryType,
    kind: SearchKind,
    bitrate: Bitrate,
) -> Result<Found, RadioError> {
    let track = match query {
        QueryType::Link(url) => look_up(url, bitrate).await,
        QueryType::Phrase(_) if kind != SearchKind::Track => Err(RadioError::NoAlbums),
        QueryType::Phrase(phrase) => look_for(phrase, bitrate).await,
    };
    track.map(Found::track)
}

/// Up to `count` stations a search for `phrase` finds, for `!search`, each with the format
/// a directory gives for it. Their links are not tried, see `pick`.
pub async fn search(
    phrase: &str,
    count: NonZeroUsize,
) -> Result<Vec<(Candidate, Option<String>)>, RadioError> {
    let result = search::choices(phrase, count).await;
    match &result {
        Ok(found) => debug!("the radio search listed {} stations", found.len()),
        Err(err) if err.is_failure() => warn!("the radio search failed: {}", chain(err)),
        Err(err) => debug!("the radio search found no station: {}", chain(err)),
    }
    result
}

/// The station picked from `!search`, the first of its links that plays.
pub async fn pick(candidate: &Candidate, bitrate: Bitrate) -> Result<Found, RadioError> {
    let result = search::pick(candidate, bitrate).await;
    match &result {
        Ok(track) => debug!("the picked radio {} plays", track.title),
        Err(err) if err.is_failure() => {
            warn!(
                "the picked radio {} failed: {}",
                candidate.name(),
                chain(err)
            )
        }
        Err(err) => debug!(
            "the picked radio {} is no radio: {}",
            candidate.name(),
            chain(err)
        ),
    }
    result.map(Found::track)
}

async fn look_for(phrase: &str, bitrate: Bitrate) -> Result<TrackRef, RadioError> {
    let result = search::search(phrase, bitrate).await;
    match &result {
        Ok(track) => debug!("the radio search found {}", track.title),
        Err(err) if err.is_failure() => warn!("the radio search failed: {}", chain(err)),
        Err(err) => debug!("the radio search found no station: {}", chain(err)),
    }
    result
}

async fn look_up(url: &Url, bitrate: Bitrate) -> Result<TrackRef, RadioError> {
    let host = url.host_str().unwrap_or_default();
    let result = timeout(LOOKUP_TIMEOUT.get(), find(url, None, bitrate))
        .await
        .unwrap_or(Err(RadioError::Timeout));
    match &result {
        Ok(track) => debug!("found the radio {} at {host}", track.title),
        Err(err) if err.is_failure() => warn!("the radio at {host} failed: {}", chain(err)),
        Err(err) => debug!("the link at {host} is no radio: {}", chain(err)),
    }
    result
}

/// The picture of a song at `url`, for the avatar. Fetched like a station: from public
/// addresses only, also after a redirect. `Err` says why for the log, without the link.
pub async fn picture(url: &Url) -> Result<Vec<u8>, String> {
    let fetch = async {
        net::get(net::client()?, url, false)
            .await?
            .body(MAX_PICTURE)
            .await
    };
    let err = match timeout(PICTURE_TIMEOUT.get(), fetch).await {
        Ok(Ok(Some(image))) => return Ok(image),
        Ok(Ok(None)) => return Err(format!("larger than {} MB", MAX_PICTURE / 1024 / 1024)),
        Ok(Err(err)) => err,
        Err(_) => RadioError::Timeout,
    };
    // The messages of the chat speak of a radio, these of any server.
    Err(match err {
        RadioError::Status(status) => format!("the server answered with status {status}"),
        RadioError::Timeout | RadioError::Stalled => "the server did not answer in time".into(),
        RadioError::Private => "the link points to a private network".into(),
        RadioError::Connect(err) | RadioError::Dropped(err) => {
            format!("cannot reach the server: {}", chain(&err))
        }
        RadioError::BadAnswer => "the server answered in a way the bot cannot read".into(),
        RadioError::Redirects => "the link redirects too many times".into(),
        RadioError::BadRedirect => "the link redirects somewhere the bot cannot follow".into(),
        RadioError::Setup => "the bot cannot fetch anything here, see the log".into(),
        // Fetching a picture gives none of the others.
        err => chain(&err),
    })
}

/// `err` and its sources, outermost first.
fn sources<'a>(err: &'a (dyn Error + 'static)) -> impl Iterator<Item = &'a (dyn Error + 'static)> {
    std::iter::successors(Some(err), |&err| err.source())
}

/// The message with its sources, for the log. None of them holds a link.
fn chain(err: &(dyn Error + 'static)) -> String {
    sources(err)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}
