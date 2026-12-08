//! TuneIn, through the APIs its own apps use: its search (`api.tunein.com`) and the
//! links and pages of its stations (`opml.radiotime.com`). They have no documentation
//! and ask for no key, so they may change or go away at any time, then Radio Browser is
//! left. The search gives stations of other names too when it does not know the phrase,
//! so only a station whose name holds every word of the phrase plays, see
//! `has_every_word`.

use std::time::Duration;

use icu_normalizer::DecomposingNormalizerBorrowed;
use reqwest::Client;
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use tracing::debug;
use url::Url;

use super::{ASK_TIMEOUT, BoxError, Deadline, Limit, MAX_ANSWER, MAX_TRIES, Tries, or_default};
use crate::sources::{
    TrackRef,
    radio::{
        chain,
        net::{is_web, read_json},
        station::Listed,
    },
};

/// Stations TuneIn is asked about, two requests each: its links and its page.
const MAX_STATIONS: usize = 5;

/// How long TuneIn may take to describe a station. Without it the station's own page is
/// used, so it must not hold a station that plays.
const DESCRIBE_TIMEOUT: Limit = Limit {
    test: Duration::from_millis(300),
    real: Duration::from_secs(3),
};
/// Where TuneIn keeps the recording it gives for a station its apps cannot play: a file,
/// not the station.
const PLACEHOLDER_HOST: &str = "cdn-cms.tunein.com";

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
/// punctuation aside: `groove-salad` is in `Groove Salad`, `jazzfm` in `Jazz FM`.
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
            '\u{142}' => Some('l'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

pub(super) struct TuneIn<'a> {
    pub(super) client: &'a Client,
    /// Where TuneIn searches.
    pub(super) search: &'a str,
    /// Where TuneIn gives the links and pages of its stations.
    pub(super) base: &'a str,
    pub(super) deadline: &'a Deadline,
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
    pub(super) async fn search(
        &self,
        phrase: &str,
        tries: &mut Tries,
    ) -> Result<Option<TrackRef>, BoxError> {
        let url = Url::parse_with_params(
            &format!("{}/profiles", self.search),
            [("query", phrase), ("fullTextSearch", "true")],
        )?;
        let found: Found = self
            .deadline
            .run(ASK_TIMEOUT.get(), read_json(self.client, &url, MAX_ANSWER))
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
                self.ask::<Tune>("Tune.ashx", &id, ASK_TIMEOUT.get()),
                self.ask::<Description>("Describe.ashx", &id, DESCRIBE_TIMEOUT.get()),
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
