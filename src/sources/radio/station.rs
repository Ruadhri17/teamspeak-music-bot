//! A station as a track: its stream, its name and its page, checked before they reach
//! the chat.

use std::fmt;

use reqwest::header::HeaderMap;
use url::Url;

use super::{RadioError, metadata::metaint, net::is_web};
use crate::sources::{Location, TrackRef, picture_link};

/// The longest station name or song title kept, in characters.
const MAX_TEXT: usize = 200;
/// The longest page of a station kept, in bytes, it goes into a chat message.
const MAX_PAGE: usize = 256;

/// The link of a stream. Holds its path and query, which may hold a token, so `Debug`
/// shows only its host and there is no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct StreamUrl(pub(super) Url);

impl StreamUrl {
    /// For the log.
    pub(super) fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }
}

impl fmt::Debug for StreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StreamUrl({})", self.host())
    }
}

/// How the audio of a station comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Delivery {
    /// One answer that never ends, Icecast or Shoutcast.
    Stream,
    /// Short files listed by a playlist that the station renews, see `hls`.
    Hls,
}

/// A station in the queue: where its stream is, and the page it gives for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Station {
    pub(super) stream: StreamUrl,
    pub(super) delivery: Delivery,
    /// The homepage a directory lists or the station gives (`icy-url`), never the
    /// stream. At most `MAX_PAGE` bytes, without brackets or spaces, so safe in a chat
    /// link.
    page: Option<Url>,
}

impl Station {
    pub fn page(&self) -> Option<&str> {
        self.page.as_ref().map(Url::as_str)
    }
}

/// What a directory of stations says about one, for `station`. Anyone may add a station
/// to a directory, so its name and page are checked like those a station gives.
#[derive(Debug, Clone, Copy)]
pub(super) struct Listed<'a> {
    pub(super) name: &'a str,
    pub(super) homepage: &'a str,
    /// A link to the logo of the station, see `picture_link`.
    pub(super) logo: &'a str,
}

/// The station as a track. Its name as the title: the one `listed` gives, the one the
/// station gives (`icy-name`), or its host without either. Its page the same way. Its
/// logo only from `listed`.
pub(super) fn station(
    stream: Url,
    delivery: Delivery,
    headers: &HeaderMap,
    listed: Option<Listed<'_>>,
) -> Result<TrackRef, RadioError> {
    metaint(headers)?;
    let stream = StreamUrl(stream);
    let header = |name: &str| headers.get(name).map(|value| decode(value.as_bytes()));
    let title = listed
        .and_then(|listed| words(listed.name))
        .or_else(|| header("icy-name").and_then(|name| words(&name)))
        .unwrap_or_else(|| stream.host().to_owned());
    let page = listed
        .and_then(|listed| homepage(listed.homepage, &stream))
        .or_else(|| header("icy-url").and_then(|page| homepage(&page, &stream)));
    Ok(TrackRef {
        location: Location::Radio(Station {
            stream,
            delivery,
            page,
        }),
        title,
        artist: None,
        duration: None,
        picture: listed.and_then(|listed| picture_link(listed.logo)),
    })
}

/// The homepage a station gives, `http` or `https`, without a scheme taken as `http`.
/// `None` when it is the stream itself (a link on the chat must never show the stream),
/// a placeholder without a domain (`N/A`), too long for the chat or holds brackets.
fn homepage(text: &str, stream: &StreamUrl) -> Option<Url> {
    let text = text.trim();
    let page = if text.contains("://") {
        Url::parse(text)
    } else {
        Url::parse(&format!("http://{text}"))
    }
    .ok()
    .filter(is_web)?;
    let host = page.host_str()?;
    let same = page.host_str() == stream.0.host_str() && page.path() == stream.0.path();
    let usable = host.contains('.')
        && page.as_str().len() <= MAX_PAGE
        && !page.as_str().contains(['[', ']']);
    (!same && usable).then_some(page)
}

/// Text from a station: UTF-8, or Latin-1 when it is not valid UTF-8.
pub(super) fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&byte| char::from(byte)).collect(),
    }
}

/// Without control characters and outer spaces, at most `MAX_TEXT` characters. `None`
/// when nothing is left.
fn clean(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `clean` text with a letter or a digit. A name or a title of only punctuation (`-`) is
/// a placeholder of the station.
pub(super) fn words(text: &str) -> Option<String> {
    clean(text).filter(|text| text.chars().any(char::is_alphanumeric))
}
