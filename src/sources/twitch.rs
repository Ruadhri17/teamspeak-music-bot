//! `twitch` source: live channels and past broadcasts (videos) by their links, through
//! `yt-dlp` (see `yt_dlp`), without an account.
//!
//! - Only links, `yt-dlp` has no Twitch search.
//! - Only the audio rendition is read (`STREAM_FORMAT`), never the video.
//! - Twitch puts ads into the stream for viewers without a subscription, they are heard.
//! - A live channel plays until its broadcast ends, then the queue moves on.

use std::{io, ops::RangeInclusive, path::Path, process::ExitStatus};

use serde::Deserialize;
use url::Url;

use super::yt_dlp::{self, LOOKUP, RunError, StreamSpec, YtDlp, length};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{Found, Location, TrackRef},
};

/// Hosts that `sources/mod.rs` sends here. Compared exactly, a lookalike host never passes.
pub const HOSTS: &[&str] = &["twitch.tv", "www.twitch.tv", "m.twitch.tv"];

const SITE_URL: &str = "https://www.twitch.tv/";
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
/// Twitch names a channel with 4 to 25 of these, a few old ones are shorter.
const CHANNEL_LEN: RangeInclusive<usize> = 1..=25;

/// The audio rendition, `audio_only` live and `Audio_Only` in a video.
const STREAM_FORMAT: &str = "bestaudio";
const OPEN_ATTEMPTS: u32 = 2;
/// A field `yt-dlp` does not have is `null`, `--simulate` reads no stream.
const PRINTING: [&str; 3] = ["--simulate", "--output-na-placeholder", "null"];
/// What a lookup reads, see `Info`. The `title` of a live channel is made up by `yt-dlp`
/// (`<channel> (live) <date>`), the title the streamer gave is in `description`.
pub(super) const INFO_LINE: &str = r#"{"title": %(title)j, "description": %(description)j, "uploader": %(uploader)j, "is_live": %(is_live)j, "duration": %(duration)j}"#;

/// What a Twitch link points to, checked when created: a channel name of
/// `[a-z0-9_]` in lowercase, or the number of a video. Safe in a chat link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Live, it plays what the channel broadcasts now.
    Channel(String),
    /// A past broadcast or an upload.
    Video(u64),
}

impl Target {
    /// The page on the site, also what `yt-dlp` gets.
    pub fn url(&self) -> String {
        match self {
            Target::Channel(name) => format!("{SITE_URL}{name}"),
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

fn is_channel(part: &str) -> bool {
    CHANNEL_LEN.contains(&part.len())
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `twitch.tv/<channel>` or `twitch.tv/videos/<number>`. The query (`?t=` of a video, a
/// referrer) is left out, a video plays from its start.
pub fn parse_link(url: &Url) -> Result<Target, LinkError> {
    let host = url.host_str().unwrap_or_default();
    if !HOSTS.contains(&host) {
        return Err(LinkError::NotTwitch);
    }
    let parts: Vec<&str> = url
        .path_segments()
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    match parts[..] {
        ["videos", number] if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
            number
                .parse()
                .map(Target::Video)
                .map_err(|_| LinkError::NotChannelOrVideo)
        }
        [name] if is_channel(name) => {
            let name = name.to_ascii_lowercase();
            if SITE_PAGES.contains(&name.as_str()) {
                return Err(LinkError::NotChannelOrVideo);
            }
            Ok(Target::Channel(name))
        }
        _ => Err(LinkError::NotChannelOrVideo),
    }
}

/// The channel or video of a link, read without its stream: an offline channel is
/// refused before it reaches the queue.
pub async fn resolve(yt_dlp: &Path, url: &Url) -> Result<Found, TwitchError> {
    let target = parse_link(url)?;
    let mut run = YtDlp::new(yt_dlp);
    run.command.args(PRINTING).args(["--print", INFO_LINE]);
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
    let (title, duration) = match &target {
        Target::Channel(_) => (given(info.description), None),
        // A video of a broadcast that still runs grows, its length is not known yet.
        Target::Video(_) if info.is_live == Some(true) => (given(info.title), None),
        Target::Video(_) => (given(info.title), length(info.duration)),
    };
    let artist = given(info.uploader).or_else(|| match &target {
        Target::Channel(name) => Some(name.clone()),
        Target::Video(_) => None,
    });
    Ok(TrackRef {
        title: title.unwrap_or_else(|| match target {
            Target::Channel(_) => "live".to_string(),
            Target::Video(number) => format!("video {number}"),
        }),
        location: Location::Twitch(target),
        artist,
        duration,
    })
}

/// A reason in the error output that the chat can be told as it is.
fn recognised(stderr: &str) -> Option<TwitchError> {
    let stderr = stderr.to_ascii_lowercase();
    if stderr.contains("is not currently live") {
        Some(TwitchError::Offline)
    } else if stderr.contains("does not exist") {
        Some(TwitchError::NotFound)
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
        known: |stderr| recognised(stderr).map(io::Error::other),
    };
    yt_dlp::stream(spec, OPEN_ATTEMPTS, stop.clone()).map_err(TwitchError::Spawn)
}
