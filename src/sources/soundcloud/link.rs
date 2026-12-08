//! What a SoundCloud link points to: a track, a set or a short link, checked when
//! created.

use std::str::FromStr;

use url::Url;

/// Hosts that `sources/mod.rs` sends here. Compared exactly, a lookalike host never passes.
pub const HOSTS: &[&str] = &[
    "soundcloud.com",
    "www.soundcloud.com",
    "m.soundcloud.com",
    SHORT_HOST,
];
/// Short links of the app, they redirect to a track or a set.
const SHORT_HOST: &str = "on.soundcloud.com";
const SITE_URL: &str = "https://soundcloud.com/";
const TRACK_URL: &str = "https://api.soundcloud.com/tracks/";
/// Pages of a user that list tracks, the second part of `soundcloud.com/<user>/<page>`.
const USER_PAGES: &[&str] = &[
    "tracks",
    "albums",
    "sets",
    "reposts",
    "likes",
    "spotlight",
    "comments",
    "popular-tracks",
    "followers",
    "following",
];
/// First parts of a path that are pages of the site, not users.
const SITE_PAGES: &[&str] = &["discover", "search", "stations", "stream", "you", "charts"];
/// The start of the last part of a private link, its secret token.
const SECRET_TOKEN: &str = "s-";

/// Never contains the rejected text, the message may go to the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid SoundCloud id")]
pub struct InvalidId;

/// The number SoundCloud gives a track, checked when created. It stays the same when the
/// track or its user is renamed, its link does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackId(u64);

impl FromStr for TrackId {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `u64::from_str` also takes a leading `+`.
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(InvalidId);
        }
        s.parse().map(Self).map_err(|_| InvalidId)
    }
}

impl TrackId {
    pub fn url(self) -> String {
        format!("{TRACK_URL}{}", self.0)
    }
}

/// The page of a track on `soundcloud.com`, a link that `parse_link` takes as a track.
/// Only letters, digits, `-`, `_` and `/` after the site, so it is safe in a chat link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackPage(String);

impl TrackPage {
    /// `None` for anything but the page of a track, the output of `yt-dlp` is not trusted.
    pub(super) fn parse(url: &str) -> Option<Self> {
        match parse_link(&Url::parse(url).ok()?) {
            Ok(SoundcloudLink::Track(page)) => Some(Self(page)),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a SoundCloud link points to, as the URL `yt-dlp` gets: only the parts that were
/// checked, without the query (`?in=` of a track opened from a set, tracking parameters).
#[derive(Debug, PartialEq, Eq)]
pub enum SoundcloudLink {
    Track(String),
    /// An album or a playlist.
    Set(String),
    /// A link of the app, a track or a set: the output of `yt-dlp` tells which.
    Short(String),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not a SoundCloud link")]
    NotSoundcloud,
    #[error("this SoundCloud link does not point to a track, an album or a playlist")]
    NotTrackOrSet,
    #[error("private SoundCloud links are not supported")]
    Private,
}

/// The characters of a part of a SoundCloud link: a user, a track or a set.
fn is_permalink(part: &str) -> bool {
    (1..=255).contains(&part.len())
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A track opened from a set (`?in=<user>/sets/<set>`) gives the track, a whole set is
/// only added on purpose.
pub fn parse_link(url: &Url) -> Result<SoundcloudLink, LinkError> {
    let host = url.host_str().unwrap_or_default();
    if !HOSTS.contains(&host) {
        return Err(LinkError::NotSoundcloud);
    }
    let parts: Vec<&str> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    if !parts.iter().all(|part| is_permalink(part)) {
        return Err(LinkError::NotTrackOrSet);
    }
    if host == SHORT_HOST {
        return match parts[..] {
            [code] => Ok(SoundcloudLink::Short(format!(
                "https://{SHORT_HOST}/{code}"
            ))),
            _ => Err(LinkError::NotTrackOrSet),
        };
    }
    match parts[..] {
        [user, ..] if SITE_PAGES.contains(&user) => Err(LinkError::NotTrackOrSet),
        [user, "sets", set] => Ok(SoundcloudLink::Set(format!("{SITE_URL}{user}/sets/{set}"))),
        [_, "sets", _, token] if token.starts_with(SECRET_TOKEN) => Err(LinkError::Private),
        [_, track, token] if !USER_PAGES.contains(&track) && token.starts_with(SECRET_TOKEN) => {
            Err(LinkError::Private)
        }
        [user, track] if !USER_PAGES.contains(&track) => {
            Ok(SoundcloudLink::Track(format!("{SITE_URL}{user}/{track}")))
        }
        _ => Err(LinkError::NotTrackOrSet),
    }
}
