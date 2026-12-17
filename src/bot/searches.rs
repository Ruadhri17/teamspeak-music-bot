//! `!search` and `!pick`: the results of each sender, by the identity of their client,
//! kept until one of them reaches the queue, the sender searches again or they are old.
//! A picked result is looked up like a link of `!play` and keeps the order of the commands.
//! An album or a playlist adds all its songs.

use std::{collections::hash_map::Entry, num::NonZeroUsize, sync::Arc, time::Duration};

use tokio::{
    task::{AbortHandle, Id, JoinError},
    time::Instant,
};
use tracing::{Instrument, warn};

use super::{
    Bot,
    dispatch::clock,
    lookups::{part_sender, songs},
};
use crate::{
    chat,
    config::SourceKind,
    sources::{self, Choice, SearchKind},
    teamspeak::{Author, ReplyTo},
};

/// How long the results of a search can be picked from.
pub(super) const RESULTS_KEPT: Duration = Duration::from_secs(5 * 60);

/// The longest name in the list of results.
const NAME_LEN: usize = 60;
/// The longest uploader or format shown after a name. It also takes at most half of the
/// bytes of its line, so the name keeps room.
const ABOUT_LEN: usize = 30;

const FOOTER: &str = "add one to the queue with !pick <number>";

/// Without the identity of the sender there is nobody to keep the results for.
const NO_UID: &str = "the server did not say who you are, so your results cannot be kept";

/// The results of the last `!search` of one sender.
#[derive(Debug)]
pub(super) struct Results {
    /// When they came. They are forgotten `RESULTS_KEPT` later, and it tells them apart
    /// from newer ones, see `Picked`.
    pub(super) made: Instant,
    pub(super) choices: Vec<Choice>,
}

/// A `!search` running in `Bot::searches`.
#[derive(Debug)]
pub(super) struct Running {
    pub(super) task: AbortHandle,
    /// Where the results go, the place the command came from.
    reply_to: ReplyTo,
}

/// The end of a search, for the sender with `uid`.
pub(super) struct Searched {
    uid: String,
    result: Result<Vec<Choice>, String>,
}

/// The results a `!pick` came from, forgotten once its tracks are in the queue.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Picked {
    uid: String,
    made: Instant,
}

impl Bot {
    /// `!search`. Starts the search, `search_done` answers with the results. The results
    /// of an earlier search of the same sender are gone now, and a search of theirs that
    /// still runs is stopped. Searches share the slots of the lookups of `!play`.
    pub(super) fn search(
        &mut self,
        phrase: String,
        source: Option<SourceKind>,
        kind: SearchKind,
        reply_to: ReplyTo,
        author: &Author,
    ) -> Option<String> {
        let Some(uid) = author.uid.clone() else {
            return Some(NO_UID.to_string());
        };
        let config = self.config();
        // Refused before the results go, a mistyped source must not lose them.
        let source = source.unwrap_or(config.sources.default);
        if let Some(refusal) = sources::cannot_search(source, kind) {
            return Some(refusal.to_string());
        }
        self.forget_old_results();
        self.results.remove(&uid);
        let count = config.sources.search_results;
        self.start_search(uid, reply_to, async move {
            sources::search(&config, &phrase, source, kind, count).await
        });
        None
    }

    /// Runs `search` of the sender with `uid` in the background once a slot is free, in
    /// place of a search of theirs that still runs.
    pub(super) fn start_search(
        &mut self,
        uid: String,
        reply_to: ReplyTo,
        search: impl Future<Output = Result<Vec<Choice>, String>> + Send + 'static,
    ) {
        let slots = Arc::clone(&self.lookup_slots);
        let searcher = uid.clone();
        let task = self.searches.spawn(
            async move {
                let _slot = slots.acquire_owned().await.expect("never closed");
                Searched {
                    uid: searcher,
                    result: search.await,
                }
            }
            .in_current_span(),
        );
        if let Some(earlier) = self
            .running_searches
            .insert(uid, Running { task, reply_to })
        {
            earlier.task.abort();
        }
    }

    /// A search ended: its results are kept for its sender and listed on the chat. One
    /// that a newer search of the same sender replaced is dropped.
    pub(super) fn search_done(&mut self, joined: Result<(Id, Searched), JoinError>) {
        let (task, Searched { uid, result }) = match joined {
            Ok(done) => done,
            // Replaced by a newer search, see `search`.
            Err(err) if err.is_cancelled() => return,
            Err(err) => {
                warn!("search task panicked: {err}");
                let failed = self
                    .running_searches
                    .extract_if(|_, running| running.task.id() == err.id())
                    .next();
                if let Some((_, running)) = failed {
                    self.say(running.reply_to, "the search failed".to_string());
                }
                return;
            }
        };
        let Entry::Occupied(running) = self.running_searches.entry(uid) else {
            return;
        };
        if running.get().task.id() != task {
            return;
        }
        let (uid, running) = running.remove_entry();
        let reply = match result {
            Ok(choices) => {
                let reply = results_message(&choices);
                let made = Instant::now();
                self.results.insert(uid, Results { made, choices });
                reply
            }
            Err(text) => text,
        };
        self.say(running.reply_to, reply);
    }

    /// `!pick`. Looks the result up like `!play` does a link, its tracks keep the order of
    /// the commands. The results are forgotten once its tracks are in the queue, a result
    /// that does not play leaves them to pick another.
    pub(super) fn pick(
        &mut self,
        number: NonZeroUsize,
        reply_to: ReplyTo,
        author: &Author,
    ) -> Option<String> {
        let Some(uid) = author.uid.as_ref() else {
            return Some(NO_UID.to_string());
        };
        self.forget_old_results();
        let Some(results) = self.results.get(uid) else {
            let reply = if self.running_searches.contains_key(uid) {
                "your search is still running, pick when its results come"
            } else {
                "no search results, use !search first"
            };
            return Some(reply.to_string());
        };
        let Some(choice) = results.choices.get(number.get() - 1) else {
            return Some(format!(
                "no result {number}, the search found {}",
                results.choices.len()
            ));
        };
        let picked = Picked {
            uid: uid.clone(),
            made: results.made,
        };
        // One pick per list, its results go once its tracks are in the queue.
        if self.picking(&picked) {
            return Some("your last pick is still being added".to_string());
        }
        if let Some(full) = self.player.queue_full() {
            return Some(full.to_string());
        }
        if let Some(refusal) = self.too_many_lookups() {
            return Some(refusal.to_string());
        }
        let pick = choice.pick.clone();
        let config = self.config();
        let slots = Arc::clone(&self.lookup_slots);
        let sender = self.early_sender.clone();
        self.start_lookup(
            async move {
                let _slot = slots.acquire_owned().await.expect("never closed");
                let early = part_sender(sender);
                sources::pick(&config, &pick, Some(&early)).await
            },
            reply_to,
            Some(picked),
        );
        None
    }

    /// The results a `!pick` came from, after its tracks reached the queue. Newer results
    /// of the same sender stay.
    pub(super) fn forget_picked(&mut self, picked: Picked) {
        if self
            .results
            .get(&picked.uid)
            .is_some_and(|results| results.made == picked.made)
        {
            self.results.remove(&picked.uid);
        }
    }

    /// Results kept longer than `RESULTS_KEPT`, forgotten when the next `!search` or
    /// `!pick` comes, no timer needed.
    fn forget_old_results(&mut self) {
        let now = Instant::now();
        self.results
            .retain(|_, results| now.duration_since(results.made) < RESULTS_KEPT);
    }
}

/// The results, numbered from 1, each with who uploaded it and how long it plays, the
/// artist and song count of an album, or the format of a station. One message, every
/// line gets an equal share of it.
fn results_message(choices: &[Choice]) -> String {
    let share = chat::line_budget(choices.len(), Some(FOOTER));
    let lines = choices.iter().zip(1..).map(|(choice, number)| {
        let details = [
            choice
                .about
                .as_deref()
                .map(|about| chat::fit(about, ABOUT_LEN, share / 2)),
            choice.songs.map(songs),
            choice.duration.map(clock),
        ];
        let details: Vec<String> = details.into_iter().flatten().collect();
        let details = if details.is_empty() {
            String::new()
        } else {
            format!(" ({})", details.join(", "))
        };
        let prefix = format!("{number}. ");
        let room = share.saturating_sub(prefix.len() + details.len());
        prefix + &chat::fit(&choice.name, NAME_LEN, room) + &details
    });
    chat::message(lines, Some(FOOTER.to_string()))
}
