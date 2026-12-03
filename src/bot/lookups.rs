//! `!song add`: lookups run in the background and their tracks join the queue in the order
//! of the commands, not in the order the lookups finish.

use std::{mem, sync::Arc};

use tokio::task::{AbortHandle, Id, JoinError};
use tracing::warn;

use super::Bot;
use crate::{
    chat,
    config::SourceKind,
    player::{Enqueued, QueueFull},
    sources::{self, Found, Playlist, QueryType, SearchKind},
    teamspeak::ReplyTo,
};

/// A `!song add` whose lookup runs in `Bot::lookups`, kept in the order of the commands.
#[derive(Debug)]
pub(super) struct Pending {
    /// The lookup task, matched with the ID that `join_next_with_id` returns.
    task: AbortHandle,
    /// Where an error goes, the place the command came from.
    reply_to: ReplyTo,
    /// Parts the lookup sent before it ended, waiting for the lookups before it.
    parts: Vec<Found>,
    /// `None` while the lookup runs.
    result: Option<Result<Found, String>>,
    /// What its tracks did to the queue so far.
    queued: Queued,
}

/// The tracks of one `!song add` that reached the queue, over all its parts.
#[derive(Debug, Default)]
struct Queued {
    /// Tracks found, also those that did not fit.
    found: usize,
    added: usize,
    playlist: Option<Playlist>,
    full: Option<QueueFull>,
}

impl Bot {
    /// `!song add`. Starts the lookup, `lookup_done` queues the track in the order of the commands.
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
        let task = self.lookups.spawn(async move {
            // The semaphore is never closed. Waiting is fair, the oldest lookup goes first.
            let _slot = slots.acquire_owned().await.expect("never closed");
            let task = tokio::task::id();
            // Fails only when the bot is gone, and nobody waits for the part then.
            let early = move |found| drop(sender.send((task, found)));
            let max_playlist_len = config.sources.max_playlist_len;
            sources::resolve(
                &config.sources,
                &query,
                kind,
                source,
                max_playlist_len,
                &early,
            )
            .await
        });
        self.pending.push_back(Pending {
            task,
            reply_to,
            parts: Vec::new(),
            result: None,
            queued: Queued::default(),
        });
    }

    /// A part of a long lookup, queued at once if the lookups before it are done.
    pub(super) fn lookup_part(&mut self, task: Id, found: Found) {
        self.store_part(task, found);
        self.queue_ready();
    }

    fn store_part(&mut self, task: Id, found: Found) {
        // A lookup cancelled by `!queue clear` or a full queue has no entry any more.
        if let Some(entry) = self
            .pending
            .iter_mut()
            .find(|entry| entry.task.id() == task)
        {
            entry.parts.push(found);
        }
    }

    /// Stores the result of a lookup, then queues every finished lookup at the front of
    /// `pending`. Errors and the summary of a playlist go to the place the command came from.
    pub(super) fn lookup_done(&mut self, joined: Result<(Id, Result<Found, String>), JoinError>) {
        // The parts a lookup sent are in the channel before its end is seen here, they
        // come first.
        while let Ok((task, found)) = self.early_parts.try_recv() {
            self.store_part(task, found);
        }
        let (task, result) = match joined {
            Ok(done) => done,
            // Aborted by `!queue clear` or a full queue, which also removed the entry.
            Err(err) if err.is_cancelled() => return,
            Err(err) => {
                warn!("lookup task panicked: {err}");
                (err.id(), Err("the lookup failed".to_string()))
            }
        };
        if let Some(entry) = self
            .pending
            .iter_mut()
            .find(|entry| entry.task.id() == task)
        {
            entry.result = Some(result);
        }
        self.queue_ready();
    }

    /// Queues what the lookups at the front of `pending` have, in order: every part of the
    /// first one, and the next ones once it is done. A lookup whose tracks fill the queue
    /// is stopped.
    fn queue_ready(&mut self) {
        while let Some(mut entry) = self.pending.pop_front() {
            for found in mem::take(&mut entry.parts) {
                self.enqueue_found(&mut entry.queued, found);
            }
            let reply = if entry.queued.full.is_some() {
                entry.task.abort();
                entry.queued.reply()
            } else {
                match entry.result.take() {
                    None => {
                        self.pending.push_front(entry);
                        return;
                    }
                    Some(Ok(found)) => {
                        self.enqueue_found(&mut entry.queued, found);
                        entry.queued.reply()
                    }
                    Some(Err(text)) => Some(text),
                }
            };
            if let Some(text) = reply {
                self.say(entry.reply_to, text);
            }
        }
    }

    /// Queues the tracks of one part of a lookup.
    fn enqueue_found(&mut self, queued: &mut Queued, Found { tracks, playlist }: Found) {
        queued.found += tracks.len();
        if queued.full.is_some() {
            return;
        }
        let Enqueued { added, full } = self.player.enqueue(tracks);
        queued.added += added;
        queued.full = full;
        queued.playlist = queued.playlist.take().or(playlist);
        self.report();
        // During a goodbye the tracks only queued, they end it now.
        self.end_goodbye();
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
    let songs = if total == 1 { "song" } else { "songs" };
    let title = chat::escape(title);
    if added < total {
        format!("added {added} of {total} {songs} from {title}")
    } else {
        format!("added {added} {songs} from {title}")
    }
}
