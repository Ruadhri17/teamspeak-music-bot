//! The metadata a station sends in its stream (ICY): the song it plays now.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reqwest::header::HeaderMap;

use super::{
    RadioError,
    station::{decode, words},
};

/// Bytes of audio between two metadata blocks. Stations send about 16 KB, a much bigger
/// number cannot be right.
const MAX_METAINT: usize = 1024 * 1024;

/// What the station plays now, as its metadata says. Written by the download, read by
/// `!current`. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct NowPlaying(Arc<Mutex<Option<String>>>);

impl NowPlaying {
    pub fn get(&self) -> Option<String> {
        self.lock().clone()
    }

    fn set(&self, title: Option<String>) {
        *self.lock() = title;
    }

    /// Only a clone under the lock, a panic cannot leave it half written.
    fn lock(&self) -> MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The bytes of audio between two metadata blocks, `None` when the station sends no
/// metadata. One the bot cannot use would leave the metadata in the audio.
pub(super) fn metaint(headers: &HeaderMap) -> Result<Option<usize>, RadioError> {
    let Some(value) = headers.get("icy-metaint") else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|metaint| (1..=MAX_METAINT).contains(metaint))
        .map(Some)
        .ok_or(RadioError::BadMetadata)
}

/// Splits the metadata out of a stream: `metaint` bytes of audio, a length byte (times
/// 16), a metadata block, audio again.
pub(super) struct Splitter {
    /// `None` when the station sends no metadata, all of it is audio.
    metaint: Option<usize>,
    part: Part,
}

enum Part {
    Audio { left: usize },
    Length,
    Meta { left: usize, block: Vec<u8> },
}

/// Up to `left` bytes off the front of `data`.
fn split_off<'a>(data: &mut &'a [u8], left: &mut usize) -> &'a [u8] {
    let (head, rest) = data.split_at((*left).min(data.len()));
    *data = rest;
    *left -= head.len();
    head
}

impl Splitter {
    /// `metaint` checked by the function `metaint`.
    pub(super) fn new(metaint: Option<usize>) -> Self {
        Self {
            metaint,
            part: Part::Audio {
                left: metaint.unwrap_or(0),
            },
        }
    }

    /// The audio of `data` goes to `audio`, a title in its metadata to `now`.
    pub(super) fn feed(&mut self, mut data: &[u8], audio: &mut Vec<u8>, now: &NowPlaying) {
        let Some(metaint) = self.metaint else {
            audio.extend_from_slice(data);
            return;
        };
        while !data.is_empty() {
            match &mut self.part {
                Part::Audio { left } => {
                    audio.extend_from_slice(split_off(&mut data, left));
                    if *left == 0 {
                        self.part = Part::Length;
                    }
                }
                Part::Length => {
                    let Some((&length, rest)) = data.split_first() else {
                        break;
                    };
                    data = rest;
                    let left = usize::from(length) * 16;
                    // No block, the title stays as it is.
                    self.part = if left == 0 {
                        Part::Audio { left: metaint }
                    } else {
                        Part::Meta {
                            left,
                            block: Vec::with_capacity(left),
                        }
                    };
                }
                Part::Meta { left, block } => {
                    block.extend_from_slice(split_off(&mut data, left));
                    if *left == 0 {
                        if let Some(title) = stream_title(block) {
                            now.set(title);
                        }
                        self.part = Part::Audio { left: metaint };
                    }
                }
            }
        }
    }
}

/// The `StreamTitle` of a metadata block (`StreamTitle='Artist - Title'`, other keys may
/// follow). `None` when the block has none, `Some(None)` when it is empty or a placeholder.
fn stream_title(block: &[u8]) -> Option<Option<String>> {
    const KEY: &str = "StreamTitle='";
    let text = decode(block);
    let text = text.trim_end_matches('\0');
    let start = text.find(KEY)? + KEY.len();
    let rest = &text[start..];
    let end = rest
        .find("';")
        .unwrap_or(rest.trim_end().trim_end_matches('\'').len());
    Some(words(&rest[..end]))
}
