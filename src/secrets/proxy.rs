//! The proxy `yt-dlp` goes through, `[youtube] proxy` in `secrets.toml`. A URL that may
//! carry a user name and password, so it is kept like the other secrets: never in the
//! arguments of a process, never in the log.

use std::{fmt, sync::Arc};

use percent_encoding::percent_decode_str;
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use url::Url;

use super::Secret;

/// What `yt-dlp` accepts as a proxy.
const SCHEMES: [&str; 6] = ["socks5h", "socks5", "socks4a", "socks4", "http", "https"];

pub(super) const INVALID: &str = "must be a proxy URL like socks5h://127.0.0.1:1080, \
     with socks5h, socks5, socks4a, socks4, http or https";

/// Checked and taken apart once, while parsing: a scheme `yt-dlp` knows, a host, nothing
/// after it. Clones share the value, a lookup and a stream each take one.
#[derive(Deserialize, Clone)]
#[serde(try_from = "Secret")]
pub struct Proxy(Arc<Parts>);

struct Parts {
    url: Secret,
    /// Scheme, host and port, see `redacted`.
    redacted: String,
    /// See `reaches_ffmpeg`.
    http: bool,
    /// What `redact` replaces besides the whole URL: `user:password` and the password,
    /// as written and decoded. Empty without a password.
    masks: Vec<SecretString>,
}

impl TryFrom<Secret> for Proxy {
    type Error = &'static str;

    fn try_from(secret: Secret) -> Result<Self, Self::Error> {
        let url = Url::parse(secret.expose_secret()).map_err(|_| INVALID)?;
        let valid = SCHEMES.contains(&url.scheme())
            && matches!(url.path(), "" | "/")
            && url.query().is_none()
            && url.fragment().is_none();
        let Some(host) = url.host_str().filter(|host| valid && !host.is_empty()) else {
            return Err(INVALID);
        };
        let redacted = match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        };
        let masks = match url.password() {
            Some(password) => [
                format!("{}:{password}", url.username()),
                password.to_owned(),
                percent_decode_str(password)
                    .decode_utf8_lossy()
                    .into_owned(),
            ]
            .into_iter()
            .filter(|mask| !mask.is_empty())
            .map(SecretString::from)
            .collect(),
            None => Vec::new(),
        };
        Ok(Self(Arc::new(Parts {
            http: url.scheme() == "http",
            url: secret,
            redacted,
            masks,
        })))
    }
}

impl Proxy {
    /// The whole URL, for the environment of `yt-dlp` only.
    pub fn expose(&self) -> &str {
        self.0.url.expose_secret()
    }

    /// Scheme, host and port, without the user name and password, for the log.
    pub fn redacted(&self) -> &str {
        &self.0.redacted
    }

    /// Whether ffmpeg goes through it too. `yt-dlp` hands live streams to ffmpeg, which
    /// reads the proxy from `http_proxy` only for an `http://` URL and connects directly
    /// to any other, past the proxy.
    pub fn reaches_ffmpeg(&self) -> bool {
        self.0.http
    }

    /// `text` with the URL, its user name and password and the password alone replaced,
    /// the password as written in the URL and decoded (`%40` as `@`). For output of
    /// `yt-dlp` that goes to the log, one whole line at a time, so a cut never leaves a
    /// part of it. `yt-dlp` does not print them today, this keeps it that way if a
    /// version starts to.
    pub fn redact(&self, text: &str) -> String {
        let mut text = text.replace(self.expose(), self.redacted());
        for mask in &self.0.masks {
            text = text.replace(mask.expose_secret(), "[REDACTED]");
        }
        text
    }
}

/// Only the parts that are not secret.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Proxy").field(&self.redacted()).finish()
    }
}

/// Compares the URLs, for `Config`'s `PartialEq`.
impl PartialEq for Proxy {
    fn eq(&self, other: &Self) -> bool {
        self.expose() == other.expose()
    }
}
