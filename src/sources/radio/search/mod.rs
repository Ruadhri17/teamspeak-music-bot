//! Stations found by their names for `!play --source radio <name>`: `tunein` first, the
//! richer one, `radio_browser` after.
//!
//! Links of both are checked like links on the chat, see `link::find`. Each request has
//! its own time limit and the whole search one more, see `Deadline`.

mod radio_browser;
mod tunein;

use std::{future::Future, num::NonZeroUsize, time::Duration};

use serde::{Deserialize, Deserializer};
use tokio::time::{Instant, timeout_at};
use tracing::{debug, warn};
use url::Url;

use super::{
    Bitrate, BoxError, Limit, RadioError, chain,
    link::find,
    net::client,
    station::{Listed, StreamUrl},
};
use crate::sources::TrackRef;
use radio_browser::{Listing, listings};
use tunein::TuneIn;

/// Where the directories answer.
pub(super) struct Directories<'a> {
    pub(super) tunein_search: &'a str,
    pub(super) tunein: &'a str,
    pub(super) radio_browser: &'a str,
}

/// One name for all the servers of each, a server that refuses the connection is skipped
/// for the next. Tests never reach them, a local address is refused.
const DIRECTORIES: Directories<'static> = if cfg!(test) {
    Directories {
        tunein_search: "http://127.0.0.1:1",
        tunein: "http://127.0.0.1:1",
        radio_browser: "http://127.0.0.1:1",
    }
} else {
    Directories {
        tunein_search: "https://api.tunein.com",
        tunein: "https://opml.radiotime.com",
        radio_browser: "https://all.api.radio-browser.info",
    }
};

/// Links tried in each directory, the next one plays when one does not answer.
const MAX_TRIES: usize = 3;

/// How long a request to a directory may take. Its answers are small.
const ASK_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(1),
    real: Duration::from_secs(15),
};
/// How long TuneIn may take of a search, the rest is left for Radio Browser.
const TUNEIN_TIMEOUT: Limit = Limit {
    test: Duration::from_millis(2500),
    real: Duration::from_secs(30),
};

/// How long a link may take.
const TRY_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(1),
    real: Duration::from_secs(10),
};
/// How long a whole search may take. Lookups keep the order of the commands, so a search
/// holds back every later one.
const SEARCH_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(5),
    real: Duration::from_secs(60),
};
/// An answer of a directory is a few KB, a bigger one is not an answer.
const MAX_ANSWER: usize = 256 * 1024;

/// The end of a search. A step ends with `Timeout` at its own limit or at the end of the
/// search, whichever comes first.
struct Deadline(Instant);

impl Deadline {
    async fn run<T, E: From<RadioError>>(
        &self,
        limit: Duration,
        step: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let end = self.0.min(Instant::now() + limit);
        timeout_at(end, step)
            .await
            .unwrap_or_else(|_| Err(RadioError::Timeout.into()))
    }
}

/// The links tried so far, each only once, and why the last one failed. `bitrate`
/// chooses the variant of an HLS station.
struct Tries {
    links: Vec<Url>,
    failure: Option<RadioError>,
    bitrate: Bitrate,
}

impl Tries {
    fn new(bitrate: Bitrate) -> Self {
        Self {
            links: Vec::new(),
            failure: None,
            bitrate,
        }
    }

    /// The station at `link`, `None` when it fails or was tried already.
    async fn station(
        &mut self,
        deadline: &Deadline,
        link: Url,
        listed: Listed<'_>,
    ) -> Option<TrackRef> {
        if self.links.contains(&link) {
            return None;
        }
        match deadline
            .run(TRY_TIMEOUT.get(), find(&link, Some(listed), self.bitrate))
            .await
        {
            Ok(track) => Some(track),
            Err(err) => {
                debug!(
                    "a station of the radio search at {} failed: {}",
                    link.host_str().unwrap_or_default(),
                    chain(&err)
                );
                self.links.push(link);
                self.failure = Some(err);
                None
            }
        }
    }
}

/// The station a search finds first, TuneIn before Radio Browser, with the name and the
/// homepage the directory gives: a station often gives a placeholder or nothing.
/// `NotPlaying` when stations were found but none plays, `Search` when Radio Browser
/// cannot be asked and TuneIn found no station.
pub(super) async fn search(phrase: &str, bitrate: Bitrate) -> Result<TrackRef, RadioError> {
    search_in(&DIRECTORIES, phrase, bitrate).await
}

/// `search` in `directories`.
pub(super) async fn search_in(
    directories: &Directories<'_>,
    phrase: &str,
    bitrate: Bitrate,
) -> Result<TrackRef, RadioError> {
    let client = client()?;
    let deadline = Deadline(Instant::now() + SEARCH_TIMEOUT.get());
    let tunein_deadline = Deadline(deadline.0.min(Instant::now() + TUNEIN_TIMEOUT.get()));
    let mut tries = Tries::new(bitrate);
    let tunein = TuneIn {
        client,
        search: directories.tunein_search,
        base: directories.tunein,
        deadline: &tunein_deadline,
    };
    match tunein.search(phrase, &mut tries).await {
        Ok(Some(track)) => return Ok(track),
        Ok(None) => {}
        Err(err) => warn!(
            "the TuneIn search failed, Radio Browser is left: {}",
            chain(err.as_ref())
        ),
    }
    let asked = deadline
        .run(
            ASK_TIMEOUT.get(),
            listings(client, directories.radio_browser, phrase),
        )
        .await;
    let listings = match asked {
        Ok(listings) => listings,
        Err(err) if tries.failure.is_some() => {
            warn!(
                "the Radio Browser search failed after TuneIn: {}",
                chain(err.as_ref())
            );
            Vec::new()
        }
        Err(err) => return Err(RadioError::Search(err)),
    };
    let limit = tries.links.len() + MAX_TRIES;
    let links = listings
        .iter()
        .flat_map(|listing| listing.streams().map(move |link| (link, listing.listed())));
    for (link, listed) in links {
        if tries.links.len() == limit {
            break;
        }
        if let Some(track) = tries.station(&deadline, link, listed).await {
            return Ok(track);
        }
    }
    match tries.failure {
        Some(err) => Err(RadioError::NotPlaying(Box::new(err))),
        None => Err(RadioError::NoStation),
    }
}

/// A station of `!search` as a directory lists it, its links not tried yet, see `pick`.
/// `Debug` shows only the hosts of its links, they may hold a token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    name: String,
    homepage: String,
    /// A link to the logo of the station, see `Listed::logo`.
    logo: String,
    links: Vec<StreamUrl>,
}

impl Candidate {
    pub fn name(&self) -> &str {
        &self.name
    }

    fn listed(&self) -> Listed<'_> {
        Listed {
            name: &self.name,
            homepage: &self.homepage,
            logo: &self.logo,
        }
    }
}

/// `MP3 128 kbit/s` from what a directory says of a stream, `None` when it says nothing.
/// Anyone may add a station to a directory, so only a short codec of letters, digits and
/// `+` is shown.
pub(super) fn stream_format(codec: &str, bitrate: u32) -> Option<String> {
    let codec = codec.trim();
    let codec = (!codec.is_empty()
        && codec.len() <= 10
        && codec.chars().all(|c| c.is_ascii_alphanumeric() || c == '+'))
    .then(|| codec.to_ascii_uppercase());
    let bitrate = (bitrate > 0).then(|| format!("{bitrate} kbit/s"));
    match (codec, bitrate) {
        (Some(codec), Some(bitrate)) => Some(format!("{codec} {bitrate}")),
        (codec, bitrate) => codec.or(bitrate),
    }
}

/// Up to `count` stations a search for `phrase` finds for `!search`, TuneIn first, with
/// the format of each. Their links are not tried, `pick` does that, so a listed station
/// may not play. A station listed by both directories under the same link is listed once.
pub(super) async fn choices(
    phrase: &str,
    count: NonZeroUsize,
) -> Result<Vec<(Candidate, Option<String>)>, RadioError> {
    choices_in(&DIRECTORIES, phrase, count).await
}

/// `choices` in `directories`.
pub(super) async fn choices_in(
    directories: &Directories<'_>,
    phrase: &str,
    count: NonZeroUsize,
) -> Result<Vec<(Candidate, Option<String>)>, RadioError> {
    let count = count.get();
    let client = client()?;
    let deadline = Deadline(Instant::now() + SEARCH_TIMEOUT.get());
    let tunein_deadline = Deadline(deadline.0.min(Instant::now() + TUNEIN_TIMEOUT.get()));
    let tunein = TuneIn {
        client,
        search: directories.tunein_search,
        base: directories.tunein,
        deadline: &tunein_deadline,
    };
    let mut found = tunein.list(phrase, count).await.unwrap_or_else(|err| {
        warn!(
            "the TuneIn search failed, Radio Browser is left: {}",
            chain(err.as_ref())
        );
        Vec::new()
    });
    if found.len() < count {
        let asked = deadline
            .run(
                ASK_TIMEOUT.get(),
                listings(client, directories.radio_browser, phrase),
            )
            .await;
        match asked {
            Ok(listings) => {
                for (candidate, about) in listings.iter().filter_map(Listing::candidate) {
                    let known = found
                        .iter()
                        .any(|(listed, _)| listed.links.first() == candidate.links.first());
                    if !known {
                        found.push((candidate, about));
                    }
                }
            }
            Err(err) if !found.is_empty() => warn!(
                "the Radio Browser search failed after TuneIn: {}",
                chain(err.as_ref())
            ),
            Err(err) => return Err(RadioError::Search(err)),
        }
    }
    found.truncate(count);
    if found.is_empty() {
        return Err(RadioError::NoStation);
    }
    Ok(found)
}

/// The station picked from `!search`: its links in order, the first that plays. The
/// failure of the last link when none does.
pub(super) async fn pick(candidate: &Candidate, bitrate: Bitrate) -> Result<TrackRef, RadioError> {
    let deadline = Deadline(Instant::now() + SEARCH_TIMEOUT.get());
    let mut tries = Tries::new(bitrate);
    let listed = candidate.listed();
    for link in &candidate.links {
        if let Some(track) = tries.station(&deadline, link.0.clone(), listed).await {
            return Ok(track);
        }
    }
    Err(match tries.failure {
        Some(err) => RadioError::PickedNotPlaying(Box::new(err)),
        None => RadioError::NoStation,
    })
}

/// A number or a text of digits, 0 for anything else, one odd entry must not fail the
/// whole answer.
pub(super) fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Number(number) => number
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .unwrap_or_default(),
        serde_json::Value::String(text) => text.trim().parse().unwrap_or_default(),
        _ => 0,
    })
}

/// A text, empty for anything else, see `number`.
pub(super) fn text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => text,
        _ => String::new(),
    })
}

/// `null` as the default, one entry with a `null` must not fail the whole answer.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}
