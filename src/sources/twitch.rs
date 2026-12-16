//! `twitch` source: live channels and past broadcasts (videos) by their links, through
//! `yt-dlp` (see `yt_dlp`), without an account.
//!
//! - Only links, `yt-dlp` has no Twitch search.
//! - The audio rendition is read (`STREAM_FORMAT`), not the video.
//! - Twitch puts ads into the stream for viewers without a subscription, they are heard.
//!   During an ad the audio rendition carries 1080p video too, about 30 times the data.
//! - A live channel plays until its broadcast ends or the connection drops, then the
//!   queue moves on.

use std::{io, ops::RangeInclusive, path::Path, process::ExitStatus};

use serde::Deserialize;
use tracing::debug;
use url::Url;

use super::yt_dlp::{self, LOOKUP, PRINTING, RunError, StreamSpec, YtDlp, length};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{Found, Location, QueryType, TrackRef, picture_link},
};

/// Hosts that `sources/mod.rs` sends here. Compared exactly, a lookalike host never passes.
/// Clips have a host of their own, they are refused here with their own reason.
pub const HOSTS: &[&str] = &[
    "twitch.tv",
    "www.twitch.tv",
    "m.twitch.tv",
    "player.twitch.tv",
    "clips.twitch.tv",
];

const SITE_URL: &str = "https://www.twitch.tv/";
/// The embedded player, `player.twitch.tv/?channel=<name>` or `?video=v<number>`.
const PLAYER_HOST: &str = "player.twitch.tv";
const CLIPS_HOST: &str = "clips.twitch.tv";
/// Pages of the site with the shape of a channel link, `twitch.tv/<page>`.
const SITE_PAGES: &[&str] = &[
    "directory",
    "downloads",
    "drops",
    "friends",
    "following",
    "inventory",
    "jobs",
    "login",
    "messages",
    "p",
    "prime",
    "search",
    "settings",
    "signup",
    "store",
    "subscriptions",
    "turbo",
    "u",
    "videos",
    "wallet",
];
/// Twitch names a channel with 4 to 25 characters, a few old ones are shorter.
const CHANNEL_LEN: RangeInclusive<usize> = 1..=25;

/// The audio rendition, `audio_only` live and `Audio_Only` in a video.
const STREAM_FORMAT: &str = "bestaudio";
const OPEN_ATTEMPTS: u32 = 2;
/// What a lookup reads, see `Info`. The `title` of a live channel is made up by `yt-dlp`
/// (`<channel> (live) <date>`), the title the streamer gave is in `description`.
pub(super) const INFO_LINE: &str = r#"{"title": %(title)j, "description": %(description)j, "uploader": %(uploader)j, "is_live": %(is_live)j, "duration": %(duration)j, "picture": %(thumbnail)j}"#;

/// The name of a channel, checked when created: 1 to 25 of `[a-z0-9_]`, in lowercase, not
/// a page of the site. Safe in a chat link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelName(String);

impl ChannelName {
    /// `None` for anything but a channel name, in any case.
    pub(super) fn parse(name: &str) -> Option<Self> {
        let valid = CHANNEL_LEN.contains(&name.len())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !SITE_PAGES
                .iter()
                .any(|page| page.eq_ignore_ascii_case(name));
        valid.then(|| Self(name.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a Twitch link points to, checked when created. Safe in a chat link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Live, it plays what the channel broadcasts now.
    Channel(ChannelName),
    /// A past broadcast or an upload, by its number.
    Video(u64),
}

impl Target {
    /// The page on the site, also what `yt-dlp` gets.
    pub fn url(&self) -> String {
        match self {
            Target::Channel(name) => format!("{SITE_URL}{}", name.as_str()),
            Target::Video(number) => format!("{SITE_URL}videos/{number}"),
        }
    }
}

/// Never contains the rejected text, the message may go to the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("not a Twitch link")]
    NotTwitch,
    #[error("this Twitch link does not point to a channel or a video")]
    NotChannelOrVideo,
    #[error("Twitch clips are not supported, add a channel or a video by its link")]
    Clip,
}

/// Messages go to the chat, so they never contain `yt-dlp` output.
/// Details stay in `source()` and `stderr` for the log.
#[derive(Debug, thiserror::Error)]
pub enum TwitchError {
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error("Twitch takes a link to a channel or a video, it has no search")]
    NoSearch,
    #[error("yt-dlp could not be started")]
    Spawn(#[source] io::Error),
    #[error("Twitch did not answer in time")]
    Timeout,
    #[error("Twitch lookup failed")]
    Failed { status: ExitStatus, stderr: String },
    #[error("Twitch lookup failed")]
    Json(#[source] serde_json::Error),
    #[error("this channel is not live now")]
    Offline,
    #[error("no such Twitch channel or video")]
    NotFound,
    /// A video of a broadcast that still runs, `yt-dlp` would play its live end.
    #[error("this broadcast is still running, add its channel instead")]
    StillLive,
    #[error("Twitch offers no sound-only stream of this")]
    NoAudio,
}

impl From<RunError<Self>> for TwitchError {
    fn from(err: RunError<Self>) -> Self {
        match err {
            RunError::Spawn(err) => Self::Spawn(err),
            RunError::Timeout { .. } => Self::Timeout,
            RunError::Known(err) => err,
            RunError::Failed { status, stderr, .. } => Self::Failed { status, stderr },
        }
    }
}

/// The number of a video, digits only: `u64::from_str` also takes a leading `+`.
fn video_number(text: &str) -> Option<u64> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

/// `twitch.tv/<channel>`, `twitch.tv/videos/<number>`, or the embedded player with
/// `?channel=` or `?video=`. Otherwise the query (`?t=` of a video, a referrer) is left
/// out, a video plays from its start.
pub fn parse_link(url: &Url) -> Result<Target, LinkError> {
    let host = url.host_str().unwrap_or_default();
    if !HOSTS.contains(&host) {
        return Err(LinkError::NotTwitch);
    }
    if host == CLIPS_HOST {
        return Err(LinkError::Clip);
    }
    if host == PLAYER_HOST {
        return player_target(url).ok_or(LinkError::NotChannelOrVideo);
    }
    let parts: Vec<&str> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    match parts[..] {
        ["videos", number] => video_number(number)
            .map(Target::Video)
            .ok_or(LinkError::NotChannelOrVideo),
        [_, "clip", _] => Err(LinkError::Clip),
        [name] => ChannelName::parse(name)
            .map(Target::Channel)
            .ok_or(LinkError::NotChannelOrVideo),
        _ => Err(LinkError::NotChannelOrVideo),
    }
}

/// The channel or video the embedded player shows, `?video=` with or without its `v`.
fn player_target(url: &Url) -> Option<Target> {
    url.query_pairs()
        .find_map(|(key, value)| match key.as_ref() {
            "channel" => ChannelName::parse(&value).map(Target::Channel),
            "video" => video_number(value.strip_prefix('v').unwrap_or(&value)).map(Target::Video),
            _ => None,
        })
}

/// The channel or video of a link, read with the format a stream takes but without the
/// stream: an offline channel, a running broadcast or one without sound is refused before
/// it reaches the queue.
pub async fn resolve(yt_dlp: &Path, query: &QueryType) -> Result<Found, TwitchError> {
    let QueryType::Link(url) = query else {
        return Err(TwitchError::NoSearch);
    };
    let target = parse_link(url)?;
    let mut run = YtDlp::new(yt_dlp);
    run.command
        .args(PRINTING)
        .args(["--format", STREAM_FORMAT, "--print", INFO_LINE]);
    let json = run.output(&[&target.url()], LOOKUP, recognised).await?;
    parse_info(&json, target).map(Found::track)
}

/// A line of `INFO_LINE`.
#[derive(Deserialize)]
struct Info {
    title: Option<String>,
    description: Option<String>,
    uploader: Option<String>,
    is_live: Option<bool>,
    duration: Option<f64>,
    /// From `thumbnail`: a frame of the broadcast or of the video.
    picture: Option<String>,
}

/// The first line of a lookup as a track. A live channel shows the title the streamer
/// gave, a video its own. The streamer is the artist.
pub(super) fn parse_info(output: &[u8], target: Target) -> Result<TrackRef, TwitchError> {
    let line = output
        .split(|&byte| byte == b'\n')
        .find(|line| !line.iter().all(u8::is_ascii_whitespace))
        .unwrap_or_default();
    let info: Info = serde_json::from_slice(line).map_err(TwitchError::Json)?;
    let given = |text: Option<String>| text.filter(|text| !text.trim().is_empty());
    let uploader = given(info.uploader);
    let (title, artist, duration) = match &target {
        Target::Channel(name) => (
            given(info.description),
            Some(uploader.unwrap_or_else(|| name.as_str().to_owned())),
            None,
        ),
        Target::Video(_) if info.is_live == Some(true) => return Err(TwitchError::StillLive),
        Target::Video(_) => (given(info.title), uploader, length(info.duration)),
    };
    let title = title.unwrap_or_else(|| {
        debug!("Twitch gave no title for {}", target.url());
        match &target {
            Target::Channel(_) => "live broadcast".to_owned(),
            Target::Video(number) => format!("video {number}"),
        }
    });
    Ok(TrackRef {
        location: Location::Twitch(target),
        title,
        artist,
        duration,
        picture: info.picture.as_deref().and_then(picture_link),
    })
}

/// A reason in the error output that the chat can be told as it is. Only the errors of
/// the Twitch extractor count, other lines may say anything.
fn recognised(stderr: &str) -> Option<TwitchError> {
    let errors: Vec<String> = stderr
        .lines()
        .map(str::to_ascii_lowercase)
        .filter(|line| line.starts_with("error: [twitch"))
        .collect();
    let says = |reason: &str| errors.iter().any(|line| line.contains(reason));
    if says("is not currently live") {
        Some(TwitchError::Offline)
    } else if says("does not exist") {
        Some(TwitchError::NotFound)
    } else if says("requested format is not available") {
        Some(TwitchError::NoAudio)
    } else {
        None
    }
}

/// Starts the audio of a channel or a video, see `yt_dlp::stream`.
pub fn open(yt_dlp: &Path, target: &Target, stop: &Stopper) -> Result<AudioInput, TwitchError> {
    let path = yt_dlp.to_path_buf();
    let spec = StreamSpec {
        url: target.url(),
        format: STREAM_FORMAT,
        prepare: Box::new(move |_| YtDlp::new(&path)),
        known: Box::new(|_, stderr| recognised(stderr).map(io::Error::other)),
    };
    yt_dlp::stream(spec, OPEN_ATTEMPTS, stop.clone()).map_err(TwitchError::Spawn)
}
