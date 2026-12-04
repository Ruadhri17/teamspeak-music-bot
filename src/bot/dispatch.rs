//! A chat message to a command: parsing, permissions, running it on the player and the
//! reply. Success is silent, except for informational commands.

use std::{num::NonZeroUsize, time::Duration};

use tracing::debug;

use super::Bot;
use crate::{
    audio::FRAME_DURATION,
    chat,
    commands::Command,
    permissions::{self, Role},
    sources::TrackRef,
    teamspeak::{Author, ReplyTo, TeamspeakRequest},
};

/// The longest title in `!queue show`: 15 entries of this length fit in one message.
const QUEUE_TITLE_LEN: usize = 50;

impl Bot {
    /// Parses a chat message, checks the author's permissions and runs the command.
    /// Returns the chat reply, `None` for text that is not a command.
    pub(super) fn command(
        &mut self,
        text: &str,
        reply_to: ReplyTo,
        author: &Author,
    ) -> Option<String> {
        let command = match Command::parse(text)? {
            Ok(command) => command,
            Err(err) => return Some(err.to_string()),
        };
        if let Err(denied) = permissions::check(&command, author.role, author.in_bot_channel) {
            debug!("command from {} refused: {denied}", author.name);
            return Some(denied.to_string());
        }
        self.execute(command, reply_to, author)
    }

    /// Runs a command and returns the chat reply, if any.
    fn execute(&mut self, command: Command, reply_to: ReplyTo, author: &Author) -> Option<String> {
        // The settings show paths and the like, not for everyone in the channel.
        if command.is_config() && reply_to == ReplyTo::Channel {
            return Some("send !bot config to me in a private message".to_string());
        }
        match command {
            Command::Add {
                query,
                kind,
                source,
            } => {
                // Refused at once: after the lookup it would be refused anyway, and a lookup
                // can be a yt-dlp run of several seconds of CPU on a small server.
                if let Some(full) = self.player.queue_full() {
                    return Some(full.to_string());
                }
                self.add(query, kind, source, reply_to);
                None
            }
            Command::Pause => {
                self.player.pause();
                None
            }
            Command::Resume => {
                self.end_goodbye();
                let result = self.player.resume();
                self.report();
                result.err().map(|err| err.to_string())
            }
            Command::Next => {
                self.player.next();
                self.report();
                None
            }
            Command::Current => Some(self.current()),
            Command::Volume(None) => Some(format!("volume: {}", self.player.volume().get())),
            Command::Volume(Some(volume)) => self
                .player
                .set_volume(volume)
                .err()
                .map(|err| err.to_string()),
            Command::QueueShow { page } => Some(self.queue_show(page)),
            Command::QueueRemove { position } => self
                .player
                .queue_remove(position)
                .err()
                .map(|err| err.to_string()),
            Command::QueueClear => {
                self.queue_clear();
                None
            }
            Command::Ping => Some("pong".to_string()),
            Command::Help(text) => Some(text.to_string()),
            // The client knows the channels, it decides and answers.
            Command::Summon => {
                self.outbox.push(TeamspeakRequest::Summon {
                    sender_id: author.id,
                    reply_to,
                    admin: author.role == Role::Admin,
                });
                None
            }
            Command::ConfigList { section } => Some(self.config_list(section.as_deref())),
            Command::ConfigGet { key } => Some(self.config_get(&key)),
            Command::ConfigSet { .. } | Command::ConfigReload if self.config_busy() => {
                Some("the config file is being read, try again in a moment".to_string())
            }
            // The answers come when the file is read and checked, see `reload_done`.
            Command::ConfigSet { key, value } => {
                let label = format!("!bot config set {key} by {}", author.name);
                self.start_set(label, reply_to, key, value);
                None
            }
            Command::ConfigReload => {
                let label = format!("!bot config reload by {}", author.name);
                self.start_reload(label, Some(reply_to));
                None
            }
        }
    }

    /// `!song current`. Always replies (informational command). The position counts the
    /// frames the client sent, so it is what the channel has heard.
    fn current(&self) -> String {
        let Some(current) = self.player.current() else {
            return "nothing is playing".to_string();
        };
        let heard = *self.heard.borrow();
        let frames = if heard.stream == current.stream {
            u32::try_from(heard.frames).unwrap_or(u32::MAX)
        } else {
            0
        };
        let position = clock(FRAME_DURATION.saturating_mul(frames));
        let time = match current.track.duration {
            Some(duration) => format!("{position} / {}", clock(duration)),
            None => position,
        };
        let paused = if current.paused { ", paused" } else { "" };
        format!(
            "{} ({}, {time}{paused})",
            chat::escape(&current.track.display_name()),
            current.track.location.source_name()
        )
    }

    /// `!queue show [page]`. Always replies (informational command), in one message.
    /// Every line gets an equal share of the message and titles are cut to it, counted in
    /// bytes: a title in Korean or with emoji takes 3-4 bytes a character, and a page that
    /// did not fit would hide its last entries, which no other page shows.
    fn queue_show(&self, page: NonZeroUsize) -> String {
        let Some(page) = self
            .player
            .queue_page(page, self.config().queue.show_page_size)
        else {
            return "no such page, the queue is shorter".to_string();
        };
        let current = self.player.current();
        // Decoding ahead while the end of the current one plays, out of the queue already.
        let next = self.player.up_next();
        let footer = (page.count > 1).then(|| format!("page {}/{}", page.number, page.count));
        let count = usize::from(current.is_some())
            + usize::from(next.is_some())
            + page.entries.len().max(1);
        let share = chat::line_budget(count, footer.as_deref());
        let line = |prefix: String, track: &TrackRef| {
            let room = share.saturating_sub(prefix.len());
            prefix + &chat::fit(&track.display_name(), QUEUE_TITLE_LEN, room)
        };

        let mut lines = Vec::new();
        if let Some(current) = current {
            lines.push(line("Now: ".into(), current.track));
        }
        if let Some(next) = next {
            lines.push(line("Next: ".into(), next));
        }
        if page.entries.is_empty() {
            lines.push("the queue is empty".to_string());
        }
        for (position, track) in &page.entries {
            lines.push(line(format!("{position}. "), track));
        }
        chat::message(lines, footer)
    }

    /// `!queue clear`. Empties the queue, stops the current track and cancels the lookups
    /// of `!song add` that have not finished yet.
    pub(super) fn queue_clear(&mut self) {
        self.lookups.abort_all();
        self.pending.clear();
        self.player.clear();
        self.report();
    }
}

/// `m:ss`, or `h:mm:ss` from an hour on, in whole seconds.
pub(super) fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
