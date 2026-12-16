//! A chat message to a command: parsing, permissions, running it on the player and the
//! reply. Success is silent, except for informational commands.

use std::{num::NonZeroUsize, time::Duration};

use tracing::{debug, warn};

use super::{Bot, settings::CONFIG_BUSY};
use crate::{
    chat,
    commands::{Command, QueuePosition},
    config::{
        BotNumber,
        keys::{self, Scope},
    },
    permissions::{self, Role},
    roster::{self, Summon, Summoner},
    sources::{TrackRef, radio::NowPlaying},
    teamspeak::{Author, ReplyTo, TeamspeakRequest},
};

/// The longest title in `!queue`: 15 entries of this length fit in one message.
const QUEUE_TITLE_LEN: usize = 50;

/// The reply to any other command on the server chat.
const SERVER_CHAT_HINT: &str = "on the server chat I answer only !summon [number] and !bot list, \
    send other commands in my channel or to me in a private message";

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
        self.checked(command, reply_to, author)
    }

    /// A message on the server chat. Every bot sees it, the first one on the server answers,
    /// in private, and only to the commands that do not need a bot in the author's channel.
    pub(super) fn server_message(&mut self, author: &Author, text: &str) {
        if !roster::answers_server_chat(&self.roster.members(), self.number) {
            return;
        }
        let reply_to = ReplyTo::Client(author.id);
        let reply = match Command::parse(text) {
            None => return,
            Some(Ok(command @ (Command::Summon(_) | Command::BotList))) => {
                self.checked(command, reply_to, author)
            }
            // A wrong `!summon` or `!bot` gets its usage, like anywhere else.
            Some(Err(err)) if matches!(first_word(text), "!summon" | "!bot") => {
                Some(err.to_string())
            }
            Some(_) => Some(SERVER_CHAT_HINT.to_owned()),
        };
        if let Some(text) = reply {
            self.say(reply_to, text);
        }
    }

    /// Checks the author's permissions and runs the command, returns the chat reply.
    fn checked(&mut self, command: Command, reply_to: ReplyTo, author: &Author) -> Option<String> {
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
            return Some("send !config to me in a private message".to_string());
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
                if let Some(refusal) = self.too_many_lookups() {
                    return Some(refusal.to_string());
                }
                self.add(query, kind, source, reply_to);
                None
            }
            Command::Search {
                phrase,
                source,
                kind,
            } => self.search(phrase, source, kind, reply_to, author),
            Command::Pick { number } => self.pick(number, reply_to, author),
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
                self.end_goodbye();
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
            Command::QueueRemove { position } => {
                let by_name = matches!(position, QueuePosition::Name(_));
                // Removing the song decoded ahead starts the next one, which may fail.
                let result = self.player.queue_remove(position);
                self.report();
                match result {
                    // The only removal where the bot picks the song, so it says which one.
                    Ok(removed) if by_name => removed.first().map(removed_reply),
                    Ok(_) => None,
                    Err(err) => Some(err.to_string()),
                }
            }
            Command::QueueJump { position } => {
                let result = self.player.jump(position);
                self.report();
                self.end_goodbye();
                result.err().map(|err| err.to_string())
            }
            Command::QueueClear => {
                self.queue_clear();
                None
            }
            Command::Ping => Some("pong".to_string()),
            Command::Help(text) => Some(text.to_string()),
            Command::Summon(asked) => self.summon(asked, reply_to, author),
            // Where every bot is and why it stopped, only for an admin of all of them, and
            // not for the whole channel.
            Command::BotList => Some(roster::list(
                &self.roster.members(),
                author.fleet_admin && reply_to != ReplyTo::Channel,
            )),
            Command::ConfigList { section } => Some(self.config_list(section.as_deref())),
            Command::ConfigGet { key } => Some(self.config_get(&key)),
            Command::ConfigSet { .. } | Command::ConfigReload if self.config_busy() => {
                Some(CONFIG_BUSY.to_string())
            }
            Command::ConfigSet { key, all, .. }
                if !author.fleet_admin && (all || is_shared(&key)) =>
            {
                let what = if all {
                    "a key for all bots".to_owned()
                } else {
                    format!("{key}, it is the same for all bots")
                };
                let text = format!("only admins of admin_groups in config.toml can set {what}");
                Some(chat::escape(&text).into_owned())
            }
            // The answers come when the file is read and checked, see `reload_done`.
            Command::ConfigSet { key, value, all } => {
                let label = format!("!config set {key} by {}", author.name);
                self.start_set(label, reply_to, key, value, all)
            }
            Command::ConfigReload => {
                let label = format!("!config reload by {}", author.name);
                self.start_reload(label, Some(reply_to));
                None
            }
        }
    }

    /// `!summon [number]`: the fleet decides which bot comes, see `roster::summon`. The
    /// answers name a bot by its nickname, see `roster::name`.
    fn summon(
        &mut self,
        asked: Option<BotNumber>,
        reply_to: ReplyTo,
        author: &Author,
    ) -> Option<String> {
        let summoner = Summoner {
            channel: author.channel,
            admin: author.role == Role::Admin,
            fleet_admin: author.fleet_admin,
        };
        let (decision, requests, name) = {
            let members = self.roster.members();
            let decision = roster::summon(&members, self.number, asked, summoner);
            let requests = match &decision {
                Summon::Other(number) => members.get(number).and_then(|m| m.requests.clone()),
                _ => None,
            };
            let name = decision.bot().map_or_else(String::new, |number| {
                chat::escape(&roster::name(&members, number)).into_owned()
            });
            (decision, requests, name)
        };
        debug!(
            "!summon from {}: asked {asked:?}, sender in {:?}: {decision:?}",
            author.name, author.channel
        );
        match decision {
            // The client knows the channels, it decides and answers.
            Summon::Me => {
                self.outbox.push(TeamspeakRequest::Summon {
                    sender_id: author.id,
                    reply_to,
                    admin: summoner.admin,
                    relayed: false,
                });
                None
            }
            Summon::Other(number) => {
                // The other bot is not in this channel, it answers in private. It checks the
                // sender against its own permissions.
                let request = TeamspeakRequest::Summon {
                    sender_id: author.id,
                    reply_to: ReplyTo::Client(author.id),
                    admin: summoner.fleet_admin,
                    relayed: true,
                };
                // Never waits, a client takes its requests at once while it runs.
                let sent = match requests {
                    Some(requests) => requests.try_send(request).map_err(|err| err.to_string()),
                    None => Err("it takes no requests".to_owned()),
                };
                match sent {
                    Ok(()) => Some(format!("{name} is on its way")),
                    Err(err) => {
                        warn!("!summon could not be passed on to {number}: {err}");
                        Some(format!("{name} cannot come now"))
                    }
                }
            }
            Summon::There(_) => Some(format!("{name} is already in your channel")),
            Summon::Away(_) => Some(format!("{name} is not on the server")),
            Summon::Parked(_) => Some(format!(
                "{name} waits off the server until it is needed, !summon without a number \
                 brings a free bot"
            )),
            Summon::Unknown(_) => Some(format!("there is no {name}")),
            Summon::Busy(_) => Some(format!(
                "{name} is busy, !summon without a number brings a free bot"
            )),
            Summon::AllBusy => Some("every bot is busy".to_owned()),
        }
    }

    /// `!current`. Always replies (informational command). The position counts the
    /// frames the client sent, so it is what the channel has heard.
    fn current(&self) -> String {
        let Some(current) = self.player.current() else {
            return "nothing is playing".to_string();
        };
        let position = clock(self.heard.borrow().played(current.stream));
        let location = &current.track.location;
        let time = match current.track.duration {
            Some(duration) => format!("{position} / {}", clock(duration)),
            None if location.is_live() => format!("live {position}"),
            None => position,
        };
        let source = match location.page() {
            Some(page) => chat::link(&page, location.source_name()),
            None => location.source_name().to_string(),
        };
        let paused = if current.paused { ", paused" } else { "" };
        let details = format!(" ({source}, {time}{paused})");
        // A title too long for one message is cut, so the details still show.
        let room = chat::MAX_MESSAGE_LEN.saturating_sub(details.len());
        let mut name = current.track.display_name().into_owned();
        if let Some(playing) = current.now_playing.and_then(NowPlaying::get) {
            name = format!("{name}: {playing}");
        }
        let name = chat::fit(&name, usize::MAX, room);
        name + &details
    }

    /// `!queue [page]`. Always replies (informational command), in one message.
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
        let footer = (page.count > 1).then(|| format!("page {}/{}", page.number, page.count));
        let count = usize::from(current.is_some()) + page.entries.len().max(1);
        let share = chat::line_budget(count, footer.as_deref());
        let line = |prefix: String, track: &TrackRef| {
            let room = share.saturating_sub(prefix.len());
            prefix + &chat::fit(&track.display_name(), QUEUE_TITLE_LEN, room)
        };

        let mut lines = Vec::new();
        if let Some(current) = current {
            lines.push(line("Now: ".into(), current.track));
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
    /// of `!play` that have not finished yet.
    pub(super) fn queue_clear(&mut self) {
        self.lookups.abort_all();
        self.pending.clear();
        self.player.clear();
        self.report();
        // A goodbye that waited for the lookups leaves now, like one cut short by a clear.
        self.release_goodbye();
    }
}

/// `m:ss`, or `h:mm:ss` from an hour on, in whole seconds.
pub(super) fn clock(time: Duration) -> String {
    let total = time.as_secs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// `removed: <name>`, the name cut to fit one message.
fn removed_reply(track: &TrackRef) -> String {
    const PREFIX: &str = "removed: ";
    let room = chat::MAX_MESSAGE_LEN - PREFIX.len();
    PREFIX.to_string() + &chat::fit(&track.display_name(), usize::MAX, room)
}

/// The command word of a message.
fn first_word(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or_default()
}

/// Whether `key` is the same for all bots. An unknown key is not, `!config set` refuses it.
fn is_shared(key: &str) -> bool {
    keys::find(key).is_some_and(|(found, _)| found.scope == Scope::Fleet)
}
