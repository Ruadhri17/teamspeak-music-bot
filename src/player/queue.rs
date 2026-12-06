//! The song queue and the queue operations of the player.

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    ops::{Range, RangeInclusive},
};

use super::{Player, PlayerError, state::State};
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

    /// `ahead` as in `full`.
    pub(super) fn push(&mut self, track: TrackRef, ahead: usize) -> Result<(), QueueFull> {
        if let Some(full) = self.full(ahead) {
            return Err(full);
        }
        self.tracks.push_back(track);
        Ok(())
    }

    /// `Some` when the queue takes no more songs. `ahead` songs decoded ahead left it
    /// already, they still count, `!queue` numbers them with the rest.
    pub(super) fn full(&self, ahead: usize) -> Option<QueueFull> {
        self.max_len
            .filter(|max| self.tracks.len() + ahead >= max.get())
            .map(QueueFull)
    }

    pub(super) fn pop_next(&mut self) -> Option<TrackRef> {
        self.tracks.pop_front()
    }

    /// The songs at `indices`, counted from 0, which must be in the queue.
    pub(super) fn drain(&mut self, indices: Range<usize>) -> Vec<TrackRef> {
        self.tracks.drain(indices).collect()
    }

    /// Drops the first `count` songs, or all of them when there are fewer.
    pub(super) fn drop_front(&mut self, count: usize) {
        self.tracks.drain(..count.min(self.tracks.len()));
    }

    pub(super) fn len(&self) -> usize {
        self.tracks.len()
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &TrackRef> {
        self.tracks.iter()
    }

    pub(super) fn clear(&mut self) {
        self.tracks.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
}

/// Positions of the songs whose name contains `part` in any case, counted from 1. Runs of
/// spaces count as one, the words of a command are joined by one.
pub(super) fn find(tracks: &[&TrackRef], part: &str) -> Vec<NonZeroUsize> {
    let part = part.to_lowercase();
    tracks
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

/// Page `number` of `tracks`, `None` when the page is past the end.
pub(super) fn page<'a>(
    tracks: &[&'a TrackRef],
    number: NonZeroUsize,
    size: NonZeroUsize,
) -> Option<Page<'a>> {
    let count = tracks.len().div_ceil(size.get()).max(1);
    if number.get() > count {
        return None;
    }
    let start = (number.get() - 1) * size.get();
    let entries = tracks
        .iter()
        .enumerate()
        .skip(start)
        .take(size.get())
        .map(|(index, &track)| (index + 1, track))
        .collect();
    Some(Page {
        number,
        count,
        entries,
    })
}

impl Player {
    /// The songs as `!queue` numbers them: the ones decoded ahead of the end heard now,
    /// which left the queue already, then the queue. A song keeps its number until it is
    /// heard, whether it decodes ahead or not.
    fn listed(&self) -> Vec<&TrackRef> {
        self.ahead()
            .map(|playback| &playback.track)
            .chain(self.queue.iter())
            .collect()
    }

    fn listed_len(&self) -> usize {
        self.ahead().count() + self.queue.len()
    }

    /// A page of the songs after the current one, `None` when the page is past the end.
    pub fn queue_page(&self, number: NonZeroUsize, size: NonZeroUsize) -> Option<Page<'_>> {
        page(&self.listed(), number, size)
    }

    /// `Some` when the queue takes no more songs, so `!play` can refuse before a lookup.
    pub fn queue_full(&self) -> Option<QueueFull> {
        self.queue.full(self.ahead().count())
    }

    /// `position` as shown by `!queue`, a range of them, the last song, or the one song with
    /// that name. Returns the songs removed. On `Err` nothing changed.
    pub fn queue_remove(&mut self, position: QueuePosition) -> Result<Vec<TrackRef>, PlayerError> {
        match position {
            QueuePosition::Number(number) => self
                .remove_listed(number..=number)
                .ok_or(PlayerError::NoSuchPosition(number)),
            QueuePosition::Range(positions) => {
                let end = *positions.end();
                self.remove_listed(positions)
                    .ok_or(PlayerError::NoSuchPosition(end))
            }
            QueuePosition::Last => {
                let last = NonZeroUsize::new(self.listed_len()).ok_or(PlayerError::QueueEmpty)?;
                self.queue_remove(QueuePosition::Number(last))
            }
            QueuePosition::Name(part) => {
                let found = find(&self.listed(), &part);
                match found.as_slice() {
                    [] => Err(PlayerError::NoMatch(part)),
                    [position] => self.queue_remove(QueuePosition::Number(*position)),
                    _ => Err(PlayerError::SeveralMatch(found)),
                }
            }
        }
    }

    /// Positions as shown by `!queue`, both ends removed. `None`, nothing removed, when the
    /// range goes past the end or down. The songs decoded ahead go without a sound, the
    /// end heard now plays on.
    fn remove_listed(&mut self, positions: RangeInclusive<NonZeroUsize>) -> Option<Vec<TrackRef>> {
        let (from, to) = (positions.start().get() - 1, positions.end().get());
        let ahead = self.ahead().count();
        if from >= to || to > self.listed_len() {
            return None;
        }
        let playing = matches!(self.state, State::Playing(_));
        // Each removal moves the next song decoded ahead to the same index.
        let first = from.min(ahead);
        let mut removed: Vec<TrackRef> = (first..to.min(ahead))
            .filter_map(|_| self.remove_ahead(first))
            .collect();
        // `ahead` and `remove_ahead` must agree on what is decoded ahead.
        debug_assert_eq!(removed.len(), to.min(ahead) - first);
        removed.extend(
            self.queue
                .drain(from.saturating_sub(ahead)..to.saturating_sub(ahead)),
        );
        // The song that decoded is gone, the next one from what is left of the queue
        // decodes in its place. A pause holds, `resume` starts it.
        if playing && matches!(self.state, State::Idle) {
            self.play_next();
        }
        Some(removed)
    }

    /// Plays the song at `position` as shown by `!queue` now. The songs before it leave the
    /// queue, the one heard and the ones decoded ahead of it stop. One decoded ahead starts
    /// at once from what it decoded. On `Err` nothing changed.
    pub fn jump(&mut self, position: NonZeroUsize) -> Result<(), PlayerError> {
        let index = position.get() - 1;
        let ahead = self.ahead().count();
        if index < ahead {
            self.skip_heard(index + 1);
            return Ok(());
        }
        let index = index - ahead;
        if index >= self.queue.len() {
            return Err(PlayerError::NoSuchPosition(position));
        }
        self.queue.drop_front(index);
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
