//! Which frame from the audio thread goes out next, apart from the connection so it can be
//! tested without a server.
//!
//! Before the bot starts speaking (a new track from silence, or after the buffer ran dry)
//! it gathers `audio.start_buffer` of audio, so an uneven input does not break up the
//! start. A stream shorter than that starts as soon as its end is in. Frames of stopped
//! and skipped streams are dropped on the way, and the end of a stream that went out is
//! collected for the bot.

use std::collections::VecDeque;

use tokio::sync::{mpsc, watch};

use super::Heard;
use crate::audio::{FRAME_SAMPLES, Frame};

pub type Pcm = Box<[f32; FRAME_SAMPLES]>;

/// The streams that still play: from `min` on, apart from the `skipped` ones.
#[derive(Debug, Clone, Copy)]
pub struct Streams<'a> {
    /// Lower streams were stopped.
    pub min: u64,
    /// Streams above `min` removed while the one before them is still heard, in order.
    pub skipped: &'a [u64],
}

impl Streams<'_> {
    fn plays(self, stream: u64) -> bool {
        stream >= self.min && self.skipped.binary_search(&stream).is_err()
    }
}

/// Every stream from `min` on plays.
#[cfg(test)]
impl From<u64> for Streams<'_> {
    fn from(min: u64) -> Self {
        Self { min, skipped: &[] }
    }
}

pub struct Frames {
    channel: mpsc::Receiver<Frame>,
    /// Taken out of the channel but not sent yet: gathered for the start, or kept during
    /// a pause so the stopped streams behind it can be dropped.
    held: VecDeque<Frame>,
    /// Frames to gather before speaking starts, at least one.
    start: usize,
    /// Streams whose last frame went out, oldest first, until `take_ended`.
    ended: Vec<u64>,
    /// The stream of the last frame that went out while its end has not, for telling a
    /// buffer that ran dry from one whose audio is over.
    open: Option<u64>,
    /// The stream of the last frame that went out and how many of its frames did, for
    /// the bot.
    heard: watch::Sender<Heard>,
}

impl Frames {
    pub fn new(channel: mpsc::Receiver<Frame>, start: usize, heard: watch::Sender<Heard>) -> Self {
        Self {
            channel,
            held: VecDeque::new(),
            start: start.max(1),
            ended: Vec::new(),
            open: None,
            heard,
        }
    }

    /// The frame to send now, `None` when there is nothing to send yet. `speaking` is
    /// whether the previous tick sent a frame: without it the start buffer must fill first.
    /// The end of a stream reached on the way is collected, and the next stream's first
    /// frame still goes out in this call, so tracks follow each other without a gap.
    pub fn next(&mut self, streams: Streams<'_>, speaking: bool) -> Option<Pcm> {
        self.drop_stopped(streams);
        if !speaking && !self.gather(streams) {
            return None;
        }
        while let Some(frame) = self.pop(streams) {
            match frame {
                Frame::Audio { stream, pcm } => {
                    self.open = Some(stream);
                    self.count(stream);
                    return Some(pcm);
                }
                Frame::End { stream } => {
                    if self.open == Some(stream) {
                        self.open = None;
                    }
                    self.ended.push(stream);
                }
            }
        }
        None
    }

    /// A stream that still plays has sent frames but not its end yet: an empty buffer now
    /// is an underrun, not the end of the audio.
    pub fn mid_stream(&self, streams: Streams<'_>) -> bool {
        self.open.is_some_and(|stream| streams.plays(stream))
    }

    /// Nothing is sent (a pause, a reconnect). The frames of stopped and skipped streams
    /// are dropped and one frame is kept, so audio threads blocked on the full channel can
    /// see their stop and end.
    pub fn hold(&mut self, streams: Streams<'_>) {
        self.drop_stopped(streams);
        if self.held.is_empty()
            && let Some(frame) = self.pop(streams)
        {
            self.held.push_back(frame);
        }
    }

    fn count(&self, stream: u64) {
        self.heard.send_modify(|heard| {
            if heard.stream == stream {
                heard.frames += 1;
            } else {
                *heard = Heard { stream, frames: 1 };
            }
        });
    }

    /// The streams heard to their end since the last call, oldest first.
    pub fn take_ended(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.ended)
    }

    /// Moves frames from the channel into `held` until the start buffer is full or a
    /// stream's end is in. `true` when sending may start.
    fn gather(&mut self, streams: Streams<'_>) -> bool {
        let audio = |frames: usize, frame: &Frame| frames + usize::from(!frame.is_end());
        let mut gathered = self.held.iter().fold(0, audio);
        let mut ended = self.held.iter().any(Frame::is_end);
        while gathered < self.start && !ended {
            match self.channel.try_recv() {
                Ok(frame) if streams.plays(frame.stream()) => {
                    gathered = audio(gathered, &frame);
                    ended = frame.is_end();
                    self.held.push_back(frame);
                }
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        true
    }

    /// The oldest frame of a stream that still plays, held ones first.
    fn pop(&mut self, streams: Streams<'_>) -> Option<Frame> {
        std::iter::from_fn(|| {
            self.held
                .pop_front()
                .or_else(|| self.channel.try_recv().ok())
        })
        .find(|frame| streams.plays(frame.stream()))
    }

    /// A skipped stream can sit behind one that plays, so every held frame is checked.
    fn drop_stopped(&mut self, streams: Streams<'_>) {
        self.held.retain(|frame| streams.plays(frame.stream()));
    }
}
