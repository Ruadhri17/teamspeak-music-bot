//! The audio of a video, `yt-dlp` writing it to its stdout.

use std::{
    io,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
};

use tracing::{debug, info};

use super::{
    Clients, Prefetched, YoutubeError, cookies_left_out, is_age_restricted, is_bot_check,
    link::VideoId, needs_account, uses_player_clients, yt_dlp_command,
};
use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
    sources::yt_dlp::{self, StreamSpec},
};

/// The last always with the `yt-dlp` defaults, see `start`. One more before them when the
/// stream starts from its lookup.
const OPEN_ATTEMPTS: u32 = 3;

/// WebM is preferred, it plays from a pipe, M4A may need to seek. Some videos have no
/// audio-only format for a client (seen with `visionos` on videos for kids), then a
/// format with video up to 360p, the decoder skips the video. Its AAC is close to
/// the audio-only formats, a higher resolution would only cost bandwidth.
const STREAM_FORMAT: &str = "bestaudio[ext=webm]/bestaudio/best[height<=360]";

/// Starts `yt-dlp` writing the audio of `id` to its stdout, see `yt_dlp::stream`.
/// Starts with `player_clients`, or with what the lookup found while it is fresh, and
/// retries while no audio has come, see `start`.
pub fn open(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    prefetched: Option<&Prefetched>,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    let prefetched = usable(config, prefetched);
    let attempts = OPEN_ATTEMPTS + u32::from(prefetched.is_some());
    start(
        yt_dlp,
        config,
        id,
        Clients::Preferred,
        prefetched,
        attempts,
        stop,
    )
}

/// One attempt with the given clients, no retry, from `prefetched` when it is usable. For
/// `yt-check`, which tests each path on its own.
pub fn open_with(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    prefetched: Option<&Prefetched>,
    stop: &Stopper,
) -> Result<AudioInput, YoutubeError> {
    let prefetched = usable(config, prefetched);
    start(yt_dlp, config, id, clients, prefetched, 1, stop)
}

/// The JSON of `prefetched` while it is fresh, and while the config still has the
/// preferred clients that found it: after a reload to `player_clients = []` the links
/// they found are what the admin turned away from.
fn usable(config: &YoutubeConfig, prefetched: Option<&Prefetched>) -> Option<Arc<str>> {
    prefetched
        .filter(|_| uses_player_clients(config, Clients::Preferred))
        .and_then(Prefetched::fresh)
}

/// The first attempt uses `clients`, starting from `prefetched` when given, the JSON of
/// the lookup. So does a retry after most failures, without it: a fresh run gets new
/// links, and the `yt-dlp` defaults may take ten times as long to start. A check only an
/// account passes, and the last attempt, go to the `yt-dlp` defaults, which take the
/// cookies. An age check ends the stream, unless the attempt went without the cookies
/// the next one takes.
fn start(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    id: &VideoId,
    clients: Clients,
    prefetched: Option<Arc<str>>,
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
                if attempt == 2 && prefetched.is_some() {
                    info!("the links of its lookup failed, stream attempt {attempt} with {with}");
                } else {
                    info!("stream attempt {attempt} with {with}");
                }
            }
            retry.running = chosen;
            let mut run = yt_dlp_command(&yt_dlp, &config, chosen);
            if uses_player_clients(&config, chosen) {
                run.starts_quickly();
            }
            if attempt == 1
                && let Some(json) = &prefetched
            {
                debug!("the stream starts from what its lookup found");
                run.load_info(Arc::clone(json));
            }
            run
        }),
        known: Box::new(move |attempt, stderr| {
            let mut retry = known_retry.lock().unwrap_or_else(PoisonError::into_inner);
            retry.needs_account = needs_account(stderr);
            let cookies_next = attempt < attempts
                && retry.running == Clients::Preferred
                && preferred_without_cookies;
            if is_age_restricted(stderr) && !cookies_next {
                Some(io::Error::other(YoutubeError::AgeRestricted))
            } else if is_bot_check(stderr) && attempt == attempts {
                Some(io::Error::other(YoutubeError::BotCheck))
            } else {
                None
            }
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
