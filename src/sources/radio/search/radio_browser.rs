//! Radio Browser, a public database of stations anyone adds to.

use reqwest::Client;
use serde::Deserialize;
use tracing::{debug, warn};
use url::Url;

use super::{BoxError, Candidate, MAX_ANSWER, number, or_default, stream_format, text};
use crate::sources::radio::{
    RadioError,
    net::{is_web, read_json},
    station::{Listed, StreamUrl},
};

/// Stations Radio Browser is asked for, the most played first.
const RADIO_BROWSER_LIMIT: &str = "10";

/// A station as Radio Browser lists it.
#[derive(Deserialize)]
pub(super) struct Listing {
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
    pub(super) hls: u8,
    #[serde(default, deserialize_with = "text")]
    codec: String,
    /// In kbit/s, 0 when not known.
    #[serde(default, deserialize_with = "number")]
    bitrate: u32,
}

impl Listing {
    /// The links to try, the one the station was added with first. None for HLS.
    pub(super) fn streams(&self) -> impl Iterator<Item = Url> {
        let web = |link: &str| Url::parse(link).ok().filter(is_web);
        [&self.url, &self.url_resolved]
            .into_iter()
            .filter(|_| self.hls == 0)
            .filter_map(move |link| web(link))
    }

    /// The station for `!search`, `None` without a link to try.
    pub(super) fn candidate(&self) -> Option<(Candidate, Option<String>)> {
        let links: Vec<StreamUrl> = self.streams().map(StreamUrl).collect();
        if links.is_empty() {
            return None;
        }
        let candidate = Candidate {
            name: self.name.clone(),
            homepage: self.homepage.clone(),
            links,
        };
        Some((candidate, stream_format(&self.codec, self.bitrate)))
    }

    pub(super) fn listed(&self) -> Listed<'_> {
        Listed {
            name: &self.name,
            homepage: &self.homepage,
        }
    }
}

/// The stations of Radio Browser named like `phrase` that worked when it last checked
/// them, the most played first.
pub(super) async fn listings(
    client: &Client,
    base: &str,
    phrase: &str,
) -> Result<Vec<Listing>, BoxError> {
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
    match read_json(client, &url, MAX_ANSWER).await {
        // Several servers answer under one name, a broken one is often gone a moment later.
        Err(first) if is_server_error(first.as_ref()) => {
            debug!("Radio Browser failed ({first}), asking once more");
            // The second error is the one logged with the search, this one would be lost.
            read_json(client, &url, MAX_ANSWER)
                .await
                .inspect_err(|_| warn!("Radio Browser failed twice, first with {first}"))
        }
        answer => answer,
    }
}

/// An error of the server itself, a 5xx status.
fn is_server_error(err: &(dyn std::error::Error + 'static)) -> bool {
    matches!(
        err.downcast_ref::<RadioError>(),
        Some(RadioError::Status(500..=599))
    )
}
