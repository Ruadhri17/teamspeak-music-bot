//! The song queue and the queue operations of the player.

use std::{collections::VecDeque, num::NonZeroUsize, ops::RangeInclusive};

use super::{Player, PlayerError};
use crate::{commands::QueuePosition, sources::TrackRef};

/// Songs waiting after the current one. Positions count from 1, as shown on the chat.
#[derive(Debug, Default)]
pub(super) struct Queue {
    tracks: VecDeque<TrackRef>,
    /// `None` means unlimited.
    max_len: Option<NonZeroUsize>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the queue is full ({0} songs)")]
pub(crate) struct QueueFull(pub(crate) NonZeroUsize);

/// One page of `!queue`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Page<'a> {
    pub(crate) number: NonZeroUsize,
    /// At least 1, an empty queue has one empty page.
    pub(crate) count: usize,
    /// Each track with its position, counted from 1.
    pub(crate) entries: Vec<(usize, &'a TrackRef)>,
}

impl Queue {
    pub(super) fn new(max_len: Option<NonZeroUsize>) -> Self {
        Self {
            tracks: VecDeque::new(),
            max_len,
        }
    }

    /// From then on, the songs already queued stay.
    pub(super) fn set_max_len(&mut self, max_len: Option<NonZeroUsize>) {
        self.max_len = max_len;
    }

    pub(super) fn push(&mut self, track: TrackRef) -> Result<(), QueueFull> {
        if let Some(full) = self.full() {
            return Err(full);
        }
        self.tracks.push_back(track);
        Ok(())
    }

    /// `Some` when the queue takes no more songs.
    pub(super) fn full(&self) -> Option<QueueFull> {
        self.max_len
            .filter(|max| self.tracks.len() >= max.get())
            .map(QueueFull)
    }

    pub(super) fn pop_next(&mut self) -> Option<TrackRef> {
        self.tracks.pop_front()
    }

    /// `position` as shown by `!queue`. `None` when there is no such position.
    pub(super) fn remove(&mut self, position: NonZeroUsize) -> Option<TrackRef> {
        self.tracks.remove(position.get() - 1)
    }

    /// Positions as shown by `!queue`, both ends removed. `None`, nothing removed, when the
    /// range goes past the end of the queue or down.
    pub(super) fn remove_range(
        &mut self,
        positions: RangeInclusive<NonZeroUsize>,
    ) -> Option<Vec<TrackRef>> {
        let (from, to) = (positions.start().get() - 1, positions.end().get());
        (from < to && to <= self.tracks.len()).then(|| self.tracks.drain(from..to).collect())
    }

    /// Drops the first `count` songs, or all of them when there are fewer.
    pub(super) fn drop_front(&mut self, count: usize) {
        self.tracks.drain(..count.min(self.tracks.len()));
    }

    pub(super) fn len(&self) -> usize {
        self.tracks.len()
    }

    pub(super) fn remove_last(&mut self) -> Option<TrackRef> {
        self.tracks.pop_back()
    }

    /// Positions of the songs whose name contains `part` in any case, counted from 1. Runs
    /// of spaces count as one, the words of a command are joined by one.
    pub(super) fn find(&self, part: &str) -> Vec<NonZeroUsize> {
        let part = part.to_lowercase();
        self.tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| {
                let name = track.display_name().to_lowercase();
                let words: Vec<&str> = name.split_whitespace().collect();
                words.join(" ").contains(&part)
            })
            .map(|(index, _)| NonZeroUsize::MIN.saturating_add(index))
            .collect()
    }

    pub(super) fn clear(&mut self) {
        self.tracks.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// `None` when the page is past the end.
    pub(super) fn page(&self, number: NonZeroUsize, size: NonZeroUsize) -> Option<Page<'_>> {
        let count = self.tracks.len().div_ceil(size.get()).max(1);
        if number.get() > count {
            return None;
        }
        let start = (number.get() - 1) * size.get();
        let entries = self
            .tracks
            .iter()
            .enumerate()
            .skip(start)
            .take(size.get())
            .map(|(index, track)| (index + 1, track))
            .collect();
        Some(Page {
            number,
            count,
            entries,
        })
    }
}

impl Player {
    /// A page of the queue, `None` when the page is past the end.
    pub fn queue_page(&self, number: NonZeroUsize, size: NonZeroUsize) -> Option<Page<'_>> {
        self.queue.page(number, size)
    }

    /// `Some` when the queue takes no more songs, so `!play` can refuse before a lookup.
    pub fn queue_full(&self) -> Option<QueueFull> {
        self.queue.full()
    }

    /// `position` as shown by `!queue`, a range of them, the last song, or the one song with
    /// that name. Returns the songs removed. On `Err` the queue is as it was.
    pub fn queue_remove(&mut self, position: QueuePosition) -> Result<Vec<TrackRef>, PlayerError> {
        match position {
            QueuePosition::Number(number) => self
                .queue
                .remove(number)
                .map(|track| vec![track])
                .ok_or(PlayerError::NoSuchPosition(number)),
            QueuePosition::Range(positions) => {
                let end = *positions.end();
                self.queue
                    .remove_range(positions)
                    .ok_or(PlayerError::NoSuchPosition(end))
            }
            QueuePosition::Last => self
                .queue
                .remove_last()
                .map(|track| vec![track])
                .ok_or(PlayerError::QueueEmpty),
            QueuePosition::Name(part) => {
                let found = self.queue.find(&part);
                match found.as_slice() {
                    [] => Err(PlayerError::NoMatch(part)),
                    [position] => self
                        .queue
                        .remove(*position)
                        .map(|track| vec![track])
                        .ok_or(PlayerError::NoSuchPosition(*position)),
                    _ => Err(PlayerError::SeveralMatch(found)),
                }
            }
        }
    }

    /// Plays the song at `position` as shown by `!queue` now. The songs before it leave the
    /// queue, the one heard and the one decoded ahead of it stop. On `Err` nothing changed.
    pub fn jump(&mut self, position: NonZeroUsize) -> Result<(), PlayerError> {
        if position.get() > self.queue.len() {
            return Err(PlayerError::NoSuchPosition(position));
        }
        self.queue.drop_front(position.get() - 1);
        self.stop_current();
        self.play_next();
        Ok(())
    }

    /// Empties the queue and stops the current track.
    pub fn clear(&mut self) {
        self.queue.clear();
        self.stop_current();
    }
}
