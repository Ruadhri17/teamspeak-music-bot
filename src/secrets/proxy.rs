//! The proxy `yt-dlp` goes through, `[youtube] proxy` in `secrets.toml`. A URL that may
//! carry a user name and password, so it is kept like the other secrets: never in the
//! arguments of a process, never in the log.

use std::{fmt, sync::Arc};

use secrecy::ExposeSecret;
use serde::Deserialize;
use url::Url;

use super::Secret;

/// What `yt-dlp` accepts as a proxy.
const SCHEMES: [&str; 6] = ["socks5h", "socks5", "socks4a", "socks4", "http", "https"];

pub(super) const INVALID: &str = "must be a proxy URL like socks5h://127.0.0.1:1080, \
     with socks5h, socks5, socks4a, socks4, http or https";

/// Checked while parsing: a scheme `yt-dlp` knows, a host, nothing after it.
/// Clones share the value, a lookup and a stream each take one.
#[derive(Deserialize, Clone)]
#[serde(try_from = "Secret")]
pub struct Proxy(Arc<Secret>);

impl TryFrom<Secret> for Proxy {
    type Error = &'static str;

    fn try_from(secret: Secret) -> Result<Self, Self::Error> {
        let url = Url::parse(secret.expose_secret()).map_err(|_| INVALID)?;
        let valid = SCHEMES.contains(&url.scheme())
            && url.host_str().is_some_and(|host| !host.is_empty())
            && matches!(url.path(), "" | "/")
            && url.query().is_none()
            && url.fragment().is_none();
        if valid {
            Ok(Self(Arc::new(secret)))
        } else {
            Err(INVALID)
        }
    }
}

impl Proxy {
    /// The whole URL, for the environment of `yt-dlp` only.
    pub fn expose(&self) -> &str {
        self.0.expose_secret()
    }

    /// Scheme, host and port, without the user name and password, for the log.
    pub fn redacted(&self) -> String {
        // Parsed before, see `try_from`.
        let Ok(url) = Url::parse(self.expose()) else {
            return "[REDACTED]".to_owned();
        };
        let host = url.host_str().unwrap_or_default();
        match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        }
    }

    /// Whether ffmpeg goes through it too. `yt-dlp` hands live streams to ffmpeg, which
    /// reads the proxy from `http_proxy` only for an `http://` URL and connects directly
    /// to any other, past the proxy.
    pub fn reaches_ffmpeg(&self) -> bool {
        Url::parse(self.expose()).is_ok_and(|url| url.scheme() == "http")
    }

    /// `text` with the URL, its user name and password and the password alone replaced,
    /// the password as written in the URL and decoded (`%40` as `@`). For output of
    /// `yt-dlp` that goes to the log, one whole line at a time, so a cut never leaves a
    /// part of it. `yt-dlp` does not print them today, this keeps it that way if a
    /// version starts to.
    pub fn redact(&self, text: &str) -> String {
        let mut text = text.replace(self.expose(), &self.redacted());
        let Ok(url) = Url::parse(self.expose()) else {
            return text;
        };
        if let Some(password) = url.password() {
            let credentials = format!("{}:{password}", url.username());
            for secret in [credentials, password.to_owned(), percent_decode(password)] {
                if !secret.is_empty() {
                    text = text.replace(&secret, "[REDACTED]");
                }
            }
        }
        text
    }
}

/// `%40` back to `@` and so on, the way a URL writes special characters.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                i += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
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
