//! The audio of a track, `yt-dlp` writing it to its stdout.

use std::{io, path::Path};

use super::{SoundcloudError, link::TrackId, recognised};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::yt_dlp::{self, StreamSpec, YtDlp},
};

/// There are no clients to change, a second attempt only helps with a passing failure.
const OPEN_ATTEMPTS: u32 = 2;
/// The best stream, never the original upload (`download`, may be a large WAV) or a
/// preview. A track with only those has no format left, see `has_no_stream`.
pub(super) const STREAM_FORMAT: &str = "bestaudio[format_id!=download][format_id!*=preview]";

/// Starts `yt-dlp` writing the audio of `id` to its stdout, see `yt_dlp::stream`.
pub fn open(yt_dlp: &Path, id: TrackId, stop: &Stopper) -> Result<AudioInput, SoundcloudError> {
    let path = yt_dlp.to_path_buf();
    let spec = StreamSpec {
        url: id.url(),
        format: STREAM_FORMAT,
        prepare: Box::new(move |_| YtDlp::new(&path)),
        known: Box::new(|_, stderr| recognised(stderr).map(io::Error::other)),
    };
    yt_dlp::stream(spec, OPEN_ATTEMPTS, stop.clone()).map_err(SoundcloudError::Spawn)
}
