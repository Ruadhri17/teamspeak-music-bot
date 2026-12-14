//! What a YouTube link points to: a video or a playlist, by IDs checked when created.

use std::{borrow::Cow, ops::RangeInclusive, str::FromStr};

use url::Url;

const YT_VIDEO_URL: &str = "https://www.youtube.com/watch?v=";
const YT_PLAYLIST_URL: &str = "https://www.youtube.com/playlist?list=";
/// Where YouTube keeps the thumbnails of videos.
const YT_PICTURE_URL: &str = "https://i.ytimg.com/vi/";
/// The start of the ID of a mix, a playlist YouTube makes for each viewer.
pub(super) const MIX_ID: &str = "RD";

/// Never contains the rejected text, the message may go to the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid YouTube id")]
pub struct InvalidId;

/// Always 11 characters of `[A-Za-z0-9_-]`, checked when created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoId(String);

impl FromStr for VideoId {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        is_id(s, 11..=11)
            .then(|| Self(s.to_owned()))
            .ok_or(InvalidId)
    }
}

/// `len` characters of [A-Za-z0-9_-], what YouTube puts in its IDs.
pub(super) fn is_id(s: &str, len: RangeInclusive<usize>) -> bool {
    len.contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl VideoId {
    pub fn url(&self) -> String {
        format!("{YT_VIDEO_URL}{}", self.0)
    }

    /// Its thumbnail of 320x180 pixels, every video has one.
    pub fn picture(&self) -> Url {
        Url::parse(&format!("{YT_PICTURE_URL}{}/mqdefault.jpg", self.0))
            .expect("an ID of safe characters makes a valid link")
    }
}

/// 2 to 64 characters of [A-Za-z0-9_-], checked when created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistId(String);

impl FromStr for PlaylistId {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        is_id(s, 2..=64)
            .then(|| Self(s.to_owned()))
            .ok_or(InvalidId)
    }
}

impl PlaylistId {
    pub fn url(&self) -> String {
        format!("{YT_PLAYLIST_URL}{}", self.0)
    }
}

/// What a YouTube link points to. Only used while resolving `!play`.
#[derive(Debug, PartialEq, Eq)]
pub enum YoutubeLink {
    Video(VideoId),
    Playlist(PlaylistId),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not a YouTube link")]
    NotYoutube,
    #[error("this YouTube link does not point to a video")]
    NoVideo,
    #[error("this YouTube link does not point to a playlist")]
    NoPlaylist,
    #[error("YouTube mixes are not supported, add a single video or a playlist")]
    MixNotSupported,
    #[error(transparent)]
    InvalidId(#[from] InvalidId),
}

/// Hosts that `sources/mod.rs` sends here. Compared exactly, a lookalike host never passes.
pub const HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

/// The value of `key` in the query of `url`, decoded.
fn query_value<'a>(url: &'a Url, key: &str) -> Option<Cow<'a, str>> {
    url.query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

/// A link with both a video and a playlist (`watch?v=..&list=..`) gives the video,
/// a whole playlist is only added on purpose.
pub fn parse_link(url: &Url) -> Result<YoutubeLink, LinkError> {
    let host = url.host_str().unwrap_or_default();
    if !HOSTS.contains(&host) {
        return Err(LinkError::NotYoutube);
    }
    let mut segments = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty());

    let id: Cow<'_, str> = match (host, segments.next(), segments.next()) {
        ("youtu.be", Some(id), _) => Cow::Borrowed(id),
        (_, Some("watch"), _) => query_value(url, "v").ok_or(LinkError::NoVideo)?,
        (_, Some("shorts" | "embed" | "live"), Some(id)) => Cow::Borrowed(id),
        (_, Some("playlist"), _) => {
            let id = query_value(url, "list").ok_or(LinkError::NoPlaylist)?;
            if id.starts_with(MIX_ID) {
                return Err(LinkError::MixNotSupported);
            }
            return Ok(YoutubeLink::Playlist(id.parse()?));
        }
        _ => return Err(LinkError::NoVideo),
    };
    Ok(YoutubeLink::Video(id.parse()?))
}
