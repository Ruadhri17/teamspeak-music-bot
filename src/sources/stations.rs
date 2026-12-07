//! Stations found by their names for `!play --source radio <name>`, in two directories:
//!
//! - TuneIn first, the richer one, through the APIs its own apps use: its search
//!   (`api.tunein.com`) and the links and pages of its stations (`opml.radiotime.com`).
//!   They have no documentation and ask for no key, so they may change or go away at any
//!   time, then Radio Browser is left. The search gives stations of other names too when
//!   it does not know the phrase, so only a station whose name holds every word of the
//!   phrase plays, see `has_every_word`.
//! - Radio Browser after, a public database of stations anyone adds to.
//!
//! Links of both are checked like links on the chat, see `radio::find`. Each request has
//! its own time limit and the whole search one more, see `Deadline`.

use std::{error::Error, future::Future, time::Duration};

use icu_normalizer::DecomposingNormalizerBorrowed;
use reqwest::Client;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use tokio::time::{Instant, timeout_at};
use tracing::{debug, warn};
use url::Url;

use crate::sources::{
    TrackRef,
    radio::{Listed, RadioError, chain, client, find, is_web, read_json},
};

type BoxError = Box<dyn Error + Send + Sync>;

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

/// Stations Radio Browser is asked for, the most played first.
const RADIO_BROWSER_LIMIT: &str = "10";
/// Links tried in each directory, the next one plays when one does not answer.
const MAX_TRIES: usize = 3;
/// Stations TuneIn is asked about, two requests each: its links and its page.
const MAX_STATIONS: usize = 5;
/// How long a request to a directory may take. Its answers are small.
const ASK_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(15)
};
/// How long TuneIn may take of a search, the rest is left for Radio Browser.
const TUNEIN_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(2500)
} else {
    Duration::from_secs(30)
};
/// How long TuneIn may take to describe a station. Without it the station's own page is
/// used, so it must not hold a station that plays.
const DESCRIBE_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(3)
};
/// Where TuneIn keeps the recording it gives for a station its apps cannot play: a file,
/// not the station.
const PLACEHOLDER_HOST: &str = "cdn-cms.tunein.com";
/// How long a link may take.
const TRY_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(10)
};
/// How long a whole search may take. Lookups keep the order of the commands, so a search
/// holds back every later one.
const SEARCH_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(5)
} else {
    Duration::from_secs(60)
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

/// The links tried so far, each only once, why the last one failed, and whether a
/// station found sends HLS, left out.
#[derive(Default)]
struct Tries {
    links: Vec<Url>,
    failure: Option<RadioError>,
    hls: bool,
}

impl Tries {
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
        match deadline.run(TRY_TIMEOUT, find(&link, Some(listed))).await {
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
pub(super) async fn search(phrase: &str) -> Result<TrackRef, RadioError> {
    search_in(&DIRECTORIES, phrase).await
}

/// `search` in `directories`.
pub(super) async fn search_in(
    directories: &Directories<'_>,
    phrase: &str,
) -> Result<TrackRef, RadioError> {
    let client = client()?;
    let deadline = Deadline(Instant::now() + SEARCH_TIMEOUT);
    let tunein_deadline = Deadline(deadline.0.min(Instant::now() + TUNEIN_TIMEOUT));
    let mut tries = Tries::default();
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
            ASK_TIMEOUT,
            listings(client, directories.radio_browser, phrase),
        )
        .await;
    let listings = match asked {
        Ok(listings) => listings,
        Err(err) if tries.failure.is_some() || tries.hls => {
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
        None if tries.hls || listings.iter().any(|listing| listing.hls != 0) => {
            debug!("the radio search found only HLS stations");
            Err(RadioError::Hls)
        }
        None => Err(RadioError::NoStation),
    }
}

/// `null` as the default, one entry with a `null` must not fail the whole answer.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// `true` or `"true"`, anything else is `false`.
fn flag<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Bool(flag) => flag,
        serde_json::Value::String(text) => text == "true",
        _ => false,
    })
}

/// Whether `id` names a station on TuneIn: `s` and digits.
fn is_station_id(id: &str) -> bool {
    id.strip_prefix('s')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `name` holds every word of `phrase`, letter case, accents, spaces and
/// punctuation aside: `radio-zet` is in `Radio ZET`, `antyradio` in `Anty Radio`.
fn has_every_word(name: &str, phrase: &str) -> bool {
    let name = fold(name);
    phrase
        .split_whitespace()
        .all(|word| name.contains(&fold(word)))
}

/// Only the lowercase letters and digits of `text`, without their accents. `l` for the
/// stroked `l`, which has no accent to take off.
fn fold(text: &str) -> String {
    DecomposingNormalizerBorrowed::new_nfd()
        .normalize(&text.to_lowercase())
        .chars()
        .filter_map(|c| match c {
            'ł' => Some('l'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

struct TuneIn<'a> {
    client: &'a Client,
    /// Where TuneIn searches.
    search: &'a str,
    /// Where TuneIn gives the links and pages of its stations.
    base: &'a str,
    deadline: &'a Deadline,
}

/// An answer of TuneIn: a status and a list of entries.
#[derive(Deserialize)]
struct Opml<T> {
    #[serde(default)]
    head: Head,
    /// Not `default`, it would ask every `T` for `Default`.
    #[serde(default = "Vec::new")]
    body: Vec<T>,
}

#[derive(Default, Deserialize)]
struct Head {
    #[serde(default, deserialize_with = "or_default")]
    status: String,
    /// Why TuneIn refused, for the log.
    #[serde(default, deserialize_with = "or_default")]
    fault: String,
}

/// What the TuneIn search finds, in groups: stations, shows, artists and more.
#[derive(Deserialize)]
struct Found {
    #[serde(rename = "Items", default, deserialize_with = "or_default")]
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    #[serde(rename = "Children", default, deserialize_with = "or_default")]
    entries: Vec<Entry>,
}

/// A station, a show or an artist, told apart by `guide_id`.
#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "GuideId", default, deserialize_with = "or_default")]
    guide_id: String,
    #[serde(rename = "Title", default, deserialize_with = "or_default")]
    title: String,
}

/// A link of a station on TuneIn.
#[derive(Deserialize)]
struct Tune {
    #[serde(default, deserialize_with = "or_default")]
    url: String,
    #[serde(default, deserialize_with = "or_default")]
    media_type: String,
    #[serde(default, deserialize_with = "flag")]
    is_hls_advanced: bool,
}

impl Tune {
    fn is_hls(&self) -> bool {
        self.media_type.eq_ignore_ascii_case("hls") || self.is_hls_advanced
    }

    /// The link to play, `None` for HLS, without a web link or for TuneIn's own recording.
    fn link(&self) -> Option<Url> {
        if self.is_hls() {
            return None;
        }
        Url::parse(&self.url)
            .ok()
            .filter(|url| is_web(url) && url.host_str() != Some(PLACEHOLDER_HOST))
    }
}

/// What TuneIn says about a station, its homepage.
#[derive(Default, Deserialize)]
struct Description {
    #[serde(default, deserialize_with = "or_default")]
    url: String,
}

impl TuneIn<'_> {
    /// The first station whose name holds every word of `phrase` and plays. `Err` when
    /// TuneIn cannot be asked, also for the links of every station, `Ok(None)` when none
    /// plays.
    async fn search(&self, phrase: &str, tries: &mut Tries) -> Result<Option<TrackRef>, BoxError> {
        let url = Url::parse_with_params(
            &format!("{}/profiles", self.search),
            [("query", phrase), ("fullTextSearch", "true")],
        )?;
        let found: Found = self
            .deadline
            .run(ASK_TIMEOUT, read_json(self.client, &url, MAX_ANSWER))
            .await?;
        let stations = found
            .groups
            .iter()
            .flat_map(|group| &group.entries)
            .filter(|entry| is_station_id(&entry.guide_id) && has_every_word(&entry.title, phrase))
            .take(MAX_STATIONS);
        let start = tries.links.len();
        let limit = start + MAX_TRIES;
        let mut unanswered = None;
        for station in stations {
            if tries.links.len() == limit {
                return Ok(None);
            }
            let id = [("id", station.guide_id.as_str())];
            let (tunes, description) = tokio::join!(
                self.ask::<Tune>("Tune.ashx", &id, ASK_TIMEOUT),
                self.ask::<Description>("Describe.ashx", &id, DESCRIBE_TIMEOUT),
            );
            let tunes = match tunes {
                Ok(tunes) => tunes,
                Err(err) => {
                    debug!(
                        "TuneIn gave no links of the station {}: {}",
                        station.guide_id,
                        chain(err.as_ref())
                    );
                    unanswered = Some(err);
                    continue;
                }
            };
            let homepage = description
                .inspect_err(|err| {
                    debug!(
                        "TuneIn gave no description of the station {}: {}",
                        station.guide_id,
                        chain(err.as_ref())
                    );
                })
                .ok()
                .and_then(|description| description.into_iter().next())
                .unwrap_or_default()
                .url;
            let listed = Listed {
                name: &station.title,
                homepage: &homepage,
            };
            tries.hls |= tunes.iter().any(Tune::is_hls);
            for link in tunes.iter().filter_map(Tune::link) {
                if tries.links.len() == limit {
                    return Ok(None);
                }
                if let Some(track) = tries.station(self.deadline, link, listed).await {
                    return Ok(Some(track));
                }
            }
        }
        match unanswered {
            Some(err) if tries.links.len() == start => Err(err),
            _ => Ok(None),
        }
    }

    /// The entries of `method` with `params`, as JSON, within `limit`.
    async fn ask<T: DeserializeOwned>(
        &self,
        method: &str,
        params: &[(&str, &str)],
        limit: Duration,
    ) -> Result<Vec<T>, BoxError> {
        let url = Url::parse_with_params(
            &format!("{}/{method}", self.base),
            params.iter().copied().chain([("render", "json")]),
        )?;
        let answer: Opml<T> = self
            .deadline
            .run(limit, read_json(self.client, &url, MAX_ANSWER))
            .await?;
        let Head { status, fault } = &answer.head;
        if status != "200" {
            return Err(format!("TuneIn answered with status {status:?}: {fault:?}").into());
        }
        Ok(answer.body)
    }
}

/// A station as Radio Browser lists it.
#[derive(Deserialize)]
struct Listing {
    #[serde(default, deserialize_with = "or_default")]
    name: String,
    /// The link the station was added with, followed by the bot like a link on the chat.
    #[serde(default, deserialize_with = "or_default")]
    url: String,
    /// `url` with its playlist and redirects followed when Radio Browser last checked it.
    /// Tried after `url`: a redirect of a station often leads to a link with a token that
    /// runs out.
    #[serde(default, deserialize_with = "or_default")]
    url_resolved: String,
    #[serde(default, deserialize_with = "or_default")]
    homepage: String,
    /// 1 for HLS, which the bot cannot play yet.
    #[serde(default, deserialize_with = "or_default")]
    hls: u8,
}

impl Listing {
    /// The links to try, the one the station was added with first. None for HLS.
    fn streams(&self) -> impl Iterator<Item = Url> {
        let web = |link: &str| Url::parse(link).ok().filter(is_web);
        [&self.url, &self.url_resolved]
            .into_iter()
            .filter(|_| self.hls == 0)
            .filter_map(move |link| web(link))
    }

    fn listed(&self) -> Listed<'_> {
        Listed {
            name: &self.name,
            homepage: &self.homepage,
        }
    }
}

/// The stations of Radio Browser named like `phrase` that worked when it last checked
/// them, the most played first.
async fn listings(client: &Client, base: &str, phrase: &str) -> Result<Vec<Listing>, BoxError> {
    let url = Url::parse_with_params(
        &format!("{base}/json/stations/search"),
        [
            ("name", phrase),
            ("limit", RADIO_BROWSER_LIMIT),
            ("hidebroken", "true"),
            ("order", "clickcount"),
            ("reverse", "true"),
        ],
    )?;
    read_json(client, &url, MAX_ANSWER).await
}
