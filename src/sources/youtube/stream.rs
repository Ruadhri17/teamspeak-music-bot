//! The audio of a video, `yt-dlp` writing it to its stdout.

use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use tracing::info;

use super::{
    Clients, YoutubeError, cookies_left_out, is_age_restricted, link::VideoId, needs_account,
    uses_player_clients, yt_dlp_command,
};
use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
    sources::yt_dlp::{self, StreamSpec},
};

/// The last always with the `yt-dlp` defaults, see `start`.
const OPEN_ATTEMPTS: u32 = 3;

/// WebM is preferred, it plays from a pipe, M4A may need to seek. Some videos have no
/// audio-only format for a client (seen with `visionos` on videos for kids), then a
/// format with video up to 360p, the decoder skips the video. Its AAC is close to
/// the audio-only formats, a higher resolution would only cost bandwidth.
const STREAM_FORMAT: &str = "bestaudio[ext=webm]/bestaudio/best[height<=360]";

/// Starts `yt-dlp` writing the audio of `id` to its stdout, see `yt_dlp::stream`.
/// Starts with `player_clients` and retries while no audio has come, see `start`.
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

/// The first attempt uses `clients`, and so does a retry after most failures: a fresh run
/// gets new links, and the `yt-dlp` defaults may take ten times as long to start. A check
/// only an account passes, and the last attempt, go to the `yt-dlp` defaults, which take
/// the cookies. An age check ends the stream, unless the attempt went without the cookies
/// the next one takes.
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
    let preferred_without_cookies = cookies_left_out(&config, Clients::Preferred);
    let retry = Arc::new(Mutex::new(Retry {
        running: clients,
        needs_account: false,
    }));
    let known_retry = Arc::clone(&retry);
    let spec = StreamSpec {
        url: id.url(),
        format: STREAM_FORMAT,
        prepare: Box::new(move |attempt| {
            let mut retry = retry.lock().unwrap_or_else(PoisonError::into_inner);
            let chosen = if attempt > 1 && (attempt == attempts || retry.needs_account) {
                Clients::Default
            } else {
                clients
            };
            if attempt > 1 {
                let with = if uses_player_clients(&config, chosen) {
                    "the preferred clients"
                } else if config.cookies_file.is_some() {
                    "the yt-dlp defaults and the cookies"
                } else {
                    "the yt-dlp defaults"
                };
                info!("stream attempt {attempt} with {with}");
            }
            retry.running = chosen;
            yt_dlp_command(&yt_dlp, &config, chosen)
        }),
        known: Box::new(move |attempt, stderr| {
            let mut retry = known_retry.lock().unwrap_or_else(PoisonError::into_inner);
            retry.needs_account = needs_account(stderr);
            let cookies_next = attempt < attempts
                && retry.running == Clients::Preferred
                && preferred_without_cookies;
            (is_age_restricted(stderr) && !cookies_next)
                .then(|| io::Error::other(YoutubeError::AgeRestricted))
        }),
    };
    yt_dlp::stream(spec, attempts, stop.clone()).map_err(YoutubeError::Spawn)
}

/// What a failed attempt of a stream tells the next one.
struct Retry {
    /// The clients of the attempt that runs.
    running: Clients,
    /// The attempt before met a check only an account passes, see `needs_account`.
    needs_account: bool,
}
