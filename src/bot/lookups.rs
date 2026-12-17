//! `!play`: lookups run in the background and their tracks join the queue in the order
//! of the commands, not in the order the lookups finish.

use std::{future::Future, sync::Arc};

use tokio::{
    sync::mpsc,
    task::{AbortHandle, Id, JoinError},
};
use tracing::{Instrument, debug, warn};

use super::{Bot, searches::Picked};
use crate::{
    chat,
    config::SourceKind,
    player::{Enqueued, QueueFull},
    sources::{self, Early, Found, Playlist, QueryType, SearchKind},
    teamspeak::ReplyTo,
};

/// Sends the parts of the lookup that calls it to `early_parts` of the bot, under the id
/// of its task. Called inside the task.
pub(super) fn part_sender(sender: mpsc::UnboundedSender<(Id, Found)>) -> impl Fn(Found) + Sync {
    let id = tokio::task::id();
    move |found| {
        // Fails only when the bot is gone, and nobody waits for the part then.
        let _ = sender.send((id, found));
    }
}

/// A `!play` whose lookup runs in `Bot::lookups`, kept in the order of the commands.
#[derive(Debug)]
pub(super) struct Pending {
    /// The lookup task, matched with the ID that `join_next_with_id` returns and the ID
    /// its parts come with.
    task: AbortHandle,
    /// Where an error goes, the place the command came from.
    reply_to: ReplyTo,
    /// Parts the lookup sent before it ended, waiting for the lookups before it.
    parts: Vec<Found>,
    /// `None` while the lookup runs.
    result: Option<Result<Found, String>>,
    /// What its tracks did to the queue so far.
    queued: Queued,
    /// For `!pick`, the results it came from, see `Bot::forget_picked`.
    picked: Option<Picked>,
}

/// The tracks of one `!play` that reached the queue, over all its parts.
#[derive(Debug, Default)]
struct Queued {
    /// Tracks found, also those that did not fit.
    found: usize,
    /// Tracks that went into the queue.
    added: usize,
    /// The playlist of the first part.
    playlist: Option<Playlist>,
    /// Set once the queue filled up, the lookup is stopped then.
    full: Option<QueueFull>,
}

/// The most `!play` and `!pick` one bot keeps before their songs reach the queue: those
/// waiting for a slot, those looked up, and those found that wait for an earlier one. The
/// slots are shared by all bots, so a flood of commands on one bot would hold the lookups
/// of every bot back for minutes.
pub(super) const MAX_LOOKUPS: usize = 10;

impl Bot {
    /// Why `!play` or `!pick` cannot start another lookup now, `None` when it can.
    pub(super) fn too_many_lookups(&self) -> Option<&'static str> {
        (self.pending.len() >= MAX_LOOKUPS)
            .then_some("too many songs are being looked up, try again in a moment")
    }

    /// `!play`. Starts the lookup, `lookup_part` and `lookup_done` queue its tracks in
    /// the order of the commands.
    /// The lookup waits for a free slot first, so a burst of commands starts at most
    /// `sources.max_parallel_lookups` processes. A waiting lookup is only a sleeping task.
    pub(super) fn add(
        &mut self,
        query: QueryType,
        kind: SearchKind,
        source: Option<SourceKind>,
        reply_to: ReplyTo,
    ) {
        // The config of now, shared, also while the lookup waits for its slot.
        let config = self.config();
        let slots = Arc::clone(&self.lookup_slots);
        let sender = self.early_sender.clone();
        self.start_lookup(
            async move {
                // The semaphore is never closed. Waiting is fair, the oldest lookup goes first.
                let _slot = slots.acquire_owned().await.expect("never closed");
                let early = part_sender(sender);
                let max_playlist_len = config.sources.max_playlist_len;
                let early: Early<'_> = &early;
                sources::resolve(&config, &query, kind, source, max_playlist_len, Some(early)).await
            },
            reply_to,
            None,
        );
    }

    /// Runs `lookup` in the background, its tracks wait for the lookups started before it.
    /// Its parts come through `part_sender`.
    pub(super) fn start_lookup(
        &mut self,
        lookup: impl Future<Output = Result<Found, String>> + Send + 'static,
        reply_to: ReplyTo,
        picked: Option<Picked>,
    ) {
        let task = self.lookups.spawn(lookup.in_current_span());
        self.pending.push_back(Pending {
            task,
            reply_to,
            parts: Vec::new(),
            result: None,
            queued: Queued::default(),
            picked,
        });
    }

    /// Whether a `!pick` from these results still waits for its track.
    pub(super) fn picking(&self, picked: &Picked) -> bool {
        self.pending
            .iter()
            .any(|entry| entry.picked.as_ref() == Some(picked))
    }

    /// A part of a long lookup, queued at once if the lookups before it are done.
    pub(super) fn lookup_part(&mut self, task: Id, found: Found) {
        self.store_part(task, found);
        self.queue_ready();
    }

    fn store_part(&mut self, task: Id, found: Found) {
        match self.pending_mut(task) {
            Some(entry) => entry.parts.push(found),
            None => debug!("a part of lookup {task} came after it was stopped, it is dropped"),
        }
    }

    fn pending_mut(&mut self, task: Id) -> Option<&mut Pending> {
        self.pending
            .iter_mut()
            .find(|entry| entry.task.id() == task)
    }

    /// Stores the result of a lookup, then queues every finished lookup at the front of
    /// `pending`. Errors and the summary of a playlist go to the place the command came from.
    pub(super) fn lookup_done(&mut self, joined: Result<(Id, Result<Found, String>), JoinError>) {
        // The parts a lookup sent are in the channel before its end is seen here, they
        // come first. They may belong to another lookup, so this always ends in `queue_ready`.
        while let Ok((task, found)) = self.early_parts.try_recv() {
            self.store_part(task, found);
        }
        match joined {
            Ok((task, result)) => {
                if let Some(entry) = self.pending_mut(task) {
                    entry.result = Some(result);
                }
            }
            // Stopped by `!queue clear` or a full queue, which also removed the entry.
            Err(err) if err.is_cancelled() => {}
            Err(err) => {
                warn!("lookup task panicked: {err}");
                if let Some(entry) = self.pending_mut(err.id()) {
                    entry.result = Some(Err("the lookup failed".to_string()));
                }
            }
        }
        self.queue_ready();
    }

    /// Queues what the lookups at the front of `pending` have, in order: every part of the
    /// first one, and the next ones once it is done. A lookup whose tracks fill the queue
    /// is stopped.
    fn queue_ready(&mut self) {
        while let Some(mut entry) = self.pending.pop_front() {
            for found in entry.parts.drain(..) {
                self.enqueue_found(&mut entry.queued, found);
            }
            let reply = match entry.result.take() {
                _ if entry.queued.full.is_some() => {
                    entry.task.abort();
                    entry.queued.reply()
                }
                None => {
                    self.pending.push_front(entry);
                    return;
                }
                Some(Ok(found)) => {
                    self.enqueue_found(&mut entry.queued, found);
                    entry.queued.reply()
                }
                // Parts that went out before the error are told with it.
                Some(Err(text)) => Some(match entry.queued.reply() {
                    Some(summary) => format!("{summary}, {text}"),
                    None => text,
                }),
            };
            // A pick that reached the queue is done, even when its rest failed or did not fit.
            if entry.queued.added > 0
                && let Some(picked) = entry.picked.take()
            {
                self.forget_picked(picked);
            }
            if let Some(text) = reply {
                self.say(entry.reply_to, text);
            }
        }
        self.release_goodbye();
    }

    /// Queues the tracks of one part of a lookup.
    fn enqueue_found(&mut self, queued: &mut Queued, Found { tracks, playlist }: Found) {
        let first = queued.found == 0;
        queued.found += tracks.len();
        if queued.full.is_some() {
            return;
        }
        // While a goodbye waits for lookups nothing starts by itself, the bot is on its way
        // out. The first tracks of a command end the wait below and start the queue.
        let start = self.held_goodbye.is_none();
        let Enqueued { added, full } = self.player.enqueue(tracks, start);
        queued.added += added;
        queued.full = full;
        if queued.playlist.is_none() {
            queued.playlist = playlist;
        }
        self.report();
        // During a goodbye the tracks only queued, the first ones of a command end it now.
        // Later parts of a long lookup belong to a command given before the goodbye.
        if first {
            self.end_goodbye();
        }
    }
}

impl Queued {
    /// The message for the sender: a full queue, or the summary of a playlist. A single
    /// track that fits is silent.
    fn reply(&self) -> Option<String> {
        let total = self
            .playlist
            .as_ref()
            .and_then(|playlist| playlist.total)
            .map_or(self.found, |total| total.max(self.found));
        let summary = || match &self.playlist {
            Some(playlist) => added_from(self.added, total, &playlist.title),
            None => format!("added {} of {total} songs", self.added),
        };
        match &self.full {
            Some(full) if self.added == 0 => Some(full.to_string()),
            Some(full) => Some(format!("{full}, {}", summary())),
            None => self.playlist.is_some().then(summary),
        }
    }
}

/// `added 3 songs from X`, or `added 100 of 182 songs from X` when part of the playlist
/// was left out. The title comes from outside the bot, so it is escaped.
fn added_from(added: usize, total: usize, title: &str) -> String {
    let title = chat::escape(title);
    if added < total {
        format!("added {added} of {} from {title}", songs(total))
    } else {
        format!("added {} from {title}", songs(added))
    }
}

/// `1 song`, `13 songs`.
pub(super) fn songs(count: usize) -> String {
    let songs = if count == 1 { "song" } else { "songs" };
    format!("{count} {songs}")
}
