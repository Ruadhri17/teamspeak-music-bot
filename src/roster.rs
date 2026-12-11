//! What the bots of a fleet know about each other: whether each runs, where it is on the
//! server and what it plays. The supervisor, the client and the bot actor of each bot
//! write their parts, the bots read it for `!bot list`, `!summon` and the server chat, and
//! the supervisor follows it to keep `fleet.ready` free bots at home.
//!
//! The decisions are plain functions of what the roster holds, so they are tested without
//! a server.

use std::collections::BTreeMap;

use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};

use crate::{chat, config::BotNumber, teamspeak::TeamspeakRequest};

/// Every bot of the fleet by its number.
pub type Members = BTreeMap<BotNumber, Member>;

/// The members of the fleet, shared by all its bots. The bots read it when they need it,
/// the supervisor waits for its changes, see `subscribe`. `watch` is also a lock that never
/// poisons.
#[derive(Clone)]
pub struct Roster(watch::Sender<Members>);

#[derive(Debug, Clone, Default)]
pub struct Member {
    pub status: Status,
    /// While its client is on the server, from the client.
    pub online: Option<Online>,
    /// The song it plays, from the bot actor.
    pub playing: Option<Song>,
    /// To its client, for a `!summon` that another bot passes on. Set when the bot starts.
    pub requests: Option<mpsc::Sender<TeamspeakRequest>>,
    /// It started and its client has not told where it is yet. It joins at home, so it
    /// takes a `!summon` and comes once it is on the server.
    pub joining: bool,
    /// Its client saw it away from home last, also while it reconnects to that channel.
    pub away: bool,
    /// It looks up songs or has songs queued, from the bot actor. It does not leave the
    /// server then, see `is_idle`.
    pub working: bool,
}

impl Member {
    /// Free for the pool of `fleet.ready`: at home, or on its way there while it joins or
    /// reconnects.
    pub fn is_free(&self) -> bool {
        !self.away
    }

    /// At home with nothing to play, also no paused song, so it may leave the server.
    pub fn is_idle(&self) -> bool {
        self.playing.is_none() && !self.working && self.online.as_ref().is_some_and(Online::at_home)
    }
}

/// From the supervisor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Running,
    /// It stopped and starts again soon, with why it stopped.
    Waiting(String),
    /// It stopped too often and stays off until SIGHUP, with why it stopped last.
    Down(String),
    /// Off the server while enough bots are free, it joins when one is taken, see
    /// `fleet.ready`.
    Parked,
}

/// The song of a bot, as `!current` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    pub name: String,
    pub paused: bool,
}

/// Where a bot is on the server, as its client sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    /// `None` when the server does not send it.
    pub uid: Option<String>,
    pub nickname: String,
    pub channel: u64,
    pub channel_name: String,
    pub home: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Online {
    pub seen: Seen,
    /// When it came to its channel. Of two bots in one channel the later one leaves, see
    /// `came_before`.
    pub since: Instant,
}

impl Online {
    fn at_home(&self) -> bool {
        self.seen.channel == self.seen.home
    }
}

impl Default for Roster {
    fn default() -> Self {
        Self(watch::channel(Members::new()).0)
    }
}

impl Roster {
    /// What the roster holds now. Held only briefly, every write waits for it.
    pub fn members(&self) -> watch::Ref<'_, Members> {
        self.0.borrow()
    }

    /// Wakes on every change of the roster.
    pub fn subscribe(&self) -> watch::Receiver<Members> {
        self.0.subscribe()
    }

    /// `number` started, its client takes requests through `requests`.
    pub fn started(&self, number: BotNumber, requests: mpsc::Sender<TeamspeakRequest>) {
        self.0.send_modify(|members| {
            members.insert(
                number,
                Member {
                    requests: Some(requests),
                    joining: true,
                    ..Member::default()
                },
            );
        });
    }

    /// `number` runs, as far as the supervisor knows.
    pub fn running(&self, number: BotNumber) {
        self.0.send_modify(|members| {
            members.entry(number).or_default().status = Status::Running;
        });
    }

    /// `number` stopped, it is no longer on the server.
    pub fn stopped(&self, number: BotNumber, status: Status) {
        self.0.send_modify(|members| {
            members.insert(
                number,
                Member {
                    status,
                    ..Member::default()
                },
            );
        });
    }

    /// `number` stays off no longer, SIGHUP gave it another try.
    pub fn revived(&self, number: BotNumber) {
        self.0.send_modify(|members| {
            if let Some(member) = members.get_mut(&number)
                && let Status::Down(why) = &mut member.status
            {
                member.status = Status::Waiting(std::mem::take(why));
            }
        });
    }

    /// `number` is no longer part of the fleet.
    pub fn remove(&self, number: BotNumber) {
        self.0.send_modify(|members| {
            members.remove(&number);
        });
    }

    /// Where the client of `number` is now, `None` while it is not on the server.
    pub fn seen(&self, number: BotNumber, seen: Option<Seen>) {
        self.0.send_if_modified(|members| {
            let Some(member) = members.get_mut(&number) else {
                return false;
            };
            let online = seen.map(|seen| {
                let since = match &member.online {
                    Some(online) if online.seen.channel == seen.channel => online.since,
                    _ => Instant::now(),
                };
                Online { seen, since }
            });
            let away = online
                .as_ref()
                .map_or(member.away, |online| !online.at_home());
            if (&member.online, member.away, member.joining) == (&online, away, false) {
                return false;
            }
            member.online = online;
            member.away = away;
            // On the server, or it could not get there, either way it is no longer on its
            // way for a `!summon`.
            member.joining = false;
            true
        });
    }

    /// Whether `number` looks up songs or has songs queued.
    pub fn working(&self, number: BotNumber, working: bool) {
        self.0
            .send_if_modified(|members| match members.get_mut(&number) {
                Some(member) if member.working != working => {
                    member.working = working;
                    true
                }
                _ => false,
            });
    }

    /// The song `number` plays now.
    pub fn playing(&self, number: BotNumber, song: Option<Song>) {
        self.0
            .send_if_modified(|members| match members.get_mut(&number) {
                Some(member) if member.playing != song => {
                    member.playing = song;
                    true
                }
                _ => false,
            });
    }
}

/// What `!summon` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Summon {
    /// The bot the sender wrote to decides with its client, as with one bot: it comes,
    /// stays, or says where it is busy.
    Me,
    /// This bot comes, its client is asked.
    Other(BotNumber),
    /// This bot is in the sender's channel already.
    There(BotNumber),
    /// This bot is not on the server.
    Away(BotNumber),
    /// The fleet has no such bot.
    Unknown(BotNumber),
    /// This bot is busy in the channel of this name.
    Busy(BotNumber, String),
    /// No bot is free.
    AllBusy,
}

/// Who sent `!summon`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summoner {
    /// Their channel, `None` when the bot cannot see it.
    pub channel: Option<u64>,
    /// An admin of the bot sent to.
    pub admin: bool,
    /// An admin of every bot, see `PermissionsConfig::fleet_admin_groups`.
    pub fleet_admin: bool,
}

/// `!summon [botN]` sent to `me`. The bot sent to comes when it is free, else the first
/// free one, else the first one that joins the server. An admin of the fleet takes `botN`
/// from any channel, an admin of `me` takes `me` when no bot is free. A bot never joins a
/// channel with another bot of the fleet in it.
pub fn summon(
    members: &Members,
    me: BotNumber,
    asked: Option<BotNumber>,
    summoner: Summoner,
) -> Summon {
    let Some(sender) = summoner.channel else {
        return Summon::Me;
    };
    let online = |number: BotNumber| members.get(&number).and_then(|m| m.online.as_ref());
    let mine = online(me);
    if mine.is_some_and(|online| online.seen.channel == sender) {
        return match asked {
            Some(number) if number != me => Summon::There(me),
            _ => Summon::Me,
        };
    }
    if let Some(there) =
        others_online(members, me).find(|(_, online)| online.seen.channel == sender)
    {
        return Summon::There(there.0);
    }
    match asked {
        Some(number) if number == me => Summon::Me,
        Some(number) if !members.contains_key(&number) => Summon::Unknown(number),
        Some(number) => match online(number) {
            None if joining(members, number) => Summon::Other(number),
            None => Summon::Away(number),
            Some(online) if online.at_home() || summoner.fleet_admin => Summon::Other(number),
            Some(online) => Summon::Busy(number, online.seen.channel_name.clone()),
        },
        None if mine.is_some_and(Online::at_home) => Summon::Me,
        None => {
            let free = others_online(members, me)
                .find(|(_, online)| online.at_home())
                .map(|(number, _)| number)
                .or_else(|| others_joining(members, me).next());
            match free {
                Some(number) => Summon::Other(number),
                None if summoner.admin || others_online(members, me).next().is_none() => Summon::Me,
                None => Summon::AllBusy,
            }
        }
    }
}

fn others_joining(members: &Members, me: BotNumber) -> impl Iterator<Item = BotNumber> {
    members
        .iter()
        .filter(move |(number, member)| **number != me && member.joining)
        .map(|(number, _)| *number)
}

fn joining(members: &Members, number: BotNumber) -> bool {
    members.get(&number).is_some_and(|member| member.joining)
}

fn others_online(members: &Members, me: BotNumber) -> impl Iterator<Item = (BotNumber, &Online)> {
    members
        .iter()
        .filter(move |(number, _)| **number != me)
        .filter_map(|(number, member)| Some((*number, member.online.as_ref()?)))
}

/// Whether `me` answers the server chat: every bot sees it, the first one on the server
/// answers.
pub fn answers_server_chat(members: &Members, me: BotNumber) -> bool {
    members
        .iter()
        .find(|(_, member)| member.online.is_some())
        .is_some_and(|(number, _)| *number == me)
}

/// The bot of the fleet that was in the channel of `me` before it came, when that channel
/// is not its home: `me` goes home then. Of two bots that came at the same instant the
/// higher number goes.
pub fn came_before(members: &Members, me: BotNumber) -> Option<BotNumber> {
    let mine = members.get(&me)?.online.as_ref()?;
    if mine.at_home() {
        return None;
    }
    others_online(members, me)
        .find(|(number, online)| {
            online.seen.channel == mine.seen.channel && (online.since, *number) < (mine.since, me)
        })
        .map(|(number, _)| number)
}

/// `!bot list`: every bot, where it is and what it plays. Admins also see the identities
/// and why a bot stopped.
pub fn list(members: &Members, admin: bool) -> String {
    let share = chat::line_budget(members.len(), None);
    let lines = members.iter().map(|(number, member)| {
        let line = describe(*number, member, admin);
        chat::fit(&line, usize::MAX, share)
    });
    chat::message(lines, None)
}

/// One line of `list`, not escaped yet.
fn describe(number: BotNumber, member: &Member, admin: bool) -> String {
    match (&member.status, &member.online) {
        (Status::Running, Some(online)) => {
            let seen = &online.seen;
            let place = if online.at_home() { "free in" } else { "in" };
            let mut line = format!("{number} {}: {place} {}", seen.nickname, seen.channel_name);
            match &member.playing {
                Some(Song {
                    name,
                    paused: false,
                }) => line += &format!(", playing {name}"),
                Some(Song { name, paused: true }) => line += &format!(", paused {name}"),
                None => {}
            }
            if admin && let Some(uid) = &seen.uid {
                line += &format!(", UID {uid}");
            }
            line
        }
        (Status::Running, None) => format!("{number}: connecting"),
        (Status::Waiting(why), _) if admin => {
            format!("{number}: joins again soon, it stopped: {why}")
        }
        (Status::Waiting(_), _) => format!("{number}: joins again soon"),
        (Status::Down(why), _) if admin => {
            format!("{number}: off until a reload of the service, it stopped too often: {why}")
        }
        (Status::Down(_), _) => format!("{number}: off"),
        (Status::Parked, _) => format!("{number}: off the server until it is needed"),
    }
}

#[cfg(test)]
mod tests;
