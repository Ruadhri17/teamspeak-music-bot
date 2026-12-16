//! The audio of a video, `yt-dlp` writing it to its stdout.

use std::{io, path::Path};

use super::{
    Clients, YoutubeError, cookies_left_out, is_age_restricted, link::VideoId, yt_dlp_command,
};
use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
    sources::yt_dlp::{self, StreamSpec},
};

/// The first with the preferred clients, the rest with the `yt-dlp` defaults.
const OPEN_ATTEMPTS: u32 = 3;

/// WebM is preferred, it plays from a pipe, M4A may need to seek. Some videos have no
/// audio-only format for a client (seen with `visionos` on videos for kids), then a
/// format with video up to 360p, the decoder skips the video. Its AAC is close to
/// the audio-only formats, a higher resolution would only cost bandwidth.
const STREAM_FORMAT: &str = "bestaudio[ext=webm]/bestaudio/best[height<=360]";

/// Starts `yt-dlp` writing the audio of `id` to its stdout, see `yt_dlp::stream`.
/// Starts with `player_clients`, retries with the `yt-dlp` defaults while no audio has come.
pub fn open(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    start(yt_dlp, config, id, Clients::Preferred, OPEN_ATTEMPTS, stop)
}

/// One attempt with the given clients, no retry. For `yt-check`, which tests each path on its own.
pub fn open_with(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    start(yt_dlp, config, id, clients, 1, stop)
}

/// The first attempt uses `clients`, retries always use the `yt-dlp` defaults. An age check
/// ends the stream, unless the first attempt went without the cookies the next one takes.
fn start(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    attempts: u32,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    let yt_dlp = yt_dlp.to_path_buf();
    let config = config.clone();
    // Only when another attempt follows, `yt-check` runs one and needs the reason.
    let cookies_next = attempts > 1 && cookies_left_out(&config, clients);
    let spec = StreamSpec {
        url: id.url(),
        format: STREAM_FORMAT,
        prepare: Box::new(move |attempt| {
            let clients = if attempt == 1 {
                clients
            } else {
                Clients::Default
            };
            yt_dlp_command(&yt_dlp, &config, clients)
        }),
        known: Box::new(move |attempt, stderr| {
            if attempt == 1 && cookies_next {
                return None;
            }
            is_age_restricted(stderr).then(|| io::Error::other(YoutubeError::AgeRestricted))
        }),
    };
    yt_dlp::stream(spec, attempts, stop.clone()).map_err(YoutubeError::Spawn)
}
