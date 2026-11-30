//! Starting the audio of a track. Defined as a trait so tests can substitute a launcher
//! that starts nothing.

use std::sync::Arc;

use tokio::sync::{mpsc, watch};

use crate::{
    audio::{self, AudioInput, Frame, PlayResult},
    config::Config,
    process::Stopper,
};

/// Starts the playback of one track.
pub trait Launcher: Send {
    /// `on_done` is boxed because methods called through `dyn Launcher` cannot be generic.
    fn launch(
        &mut self,
        input: AudioInput,
        stream: u64,
        stop: Stopper,
        on_done: Box<dyn FnOnce(PlayResult) + Send>,
    );
}

/// Production launcher. Runs the audio thread with ffmpeg (`audio::play`).
pub struct AudioLauncher {
    /// The running config, for `paths.ffmpeg_path` when a track starts.
    config: watch::Receiver<Arc<Config>>,
    frames: mpsc::Sender<Frame>,
}

impl AudioLauncher {
    pub fn new(config: watch::Receiver<Arc<Config>>, frames: mpsc::Sender<Frame>) -> Self {
        Self { config, frames }
    }
}

impl Launcher for AudioLauncher {
    fn launch(
        &mut self,
        input: AudioInput,
        stream: u64,
        stop: Stopper,
        on_done: Box<dyn FnOnce(PlayResult) + Send>,
    ) {
        let ffmpeg_path = self.config.borrow().paths.ffmpeg_path.clone();
        audio::play(
            ffmpeg_path,
            input,
            stream,
            self.frames.clone(),
            stop,
            on_done,
        );
    }
}
