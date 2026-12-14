use std::{sync::Arc, time::Duration};

use tokio::time::Instant;
use tracing::{debug, warn};
use tsclientlib::{
    ChannelId, ClientId, Connection, MessageHandle, OutCommandExt,
    prelude::{M2BClientEditExt, M2BClientUpdateExt},
};

use super::{
    ReplyTo, TeamspeakError, TeamspeakResult,
    avatar::Avatar,
    channel_infos,
    home::{self, Summon},
};
use crate::{
    config::Destination,
    permissions::{Denied, Role},
};

/// What the rest of the bot asks the client to do on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamspeakRequest {
    SendMessage {
        to: ReplyTo,
        text: String,
    },
    /// `!summon`: move to the sender's channel if the bot is at home, or always for an admin.
    Summon {
        sender_id: u16,
        reply_to: ReplyTo,
        admin: bool,
        /// Passed on by another bot of the fleet, which told the sender this bot comes.
        /// This bot checks the sender against its own permissions, see `relayed`, and
        /// answers when it cannot come.
        relayed: bool,
    },
    /// `move_to` of an event.
    Move(Destination),
    /// From an event or a change of the config. Empty clears the description.
    SetDescription(String),
    /// From an event or a change of the config.
    SetNickname(String),
    /// The avatar to show, `None` clears it. After each reload, the image may have changed
    /// under the same name.
    SetAvatar(Option<Arc<Avatar>>),
    /// The picture of the song that plays, shown over the avatar of `SetAvatar`. `None`
    /// shows that avatar again.
    SetSongAvatar(Option<Arc<Avatar>>),
}

/// A command sent to the server, its result comes later as `StreamItem::MessageResult`.
pub struct Sent {
    /// Matches the result to the command.
    pub handle: MessageHandle,
    /// Names the command in the log.
    pub label: &'static str,
    /// Who is told what when the server refuses it, for a command asked for on the chat.
    pub refused: Option<(ReplyTo, &'static str)>,
}

impl Sent {
    /// A command whose refusal is only logged.
    pub fn new(handle: MessageHandle, label: &'static str) -> Self {
        Self {
            handle,
            label,
            refused: None,
        }
    }
}

/// The reply to `!summon` when the server does not let the bot into the sender's channel:
/// a password, a full channel or too little join power.
const SUMMON_REFUSED: &str = "I cannot join your channel";

/// How long a `!summon` passed on to a bot that joins the server may wait for it, see
/// `WaitingSummons`.
const SUMMON_WAIT: Duration = Duration::from_secs(30);

/// The reply to a `!summon` passed on to a bot that cannot come.
const SUMMON_LATER: &str = "I cannot come now, try again";

/// The `!summon`s another bot passed on before this one knew its home, while it joined the
/// server or reconnected. The other bot told each sender this one comes.
#[derive(Debug, Default)]
pub struct WaitingSummons(Vec<(Instant, TeamspeakRequest)>);

impl WaitingSummons {
    /// Keeps `request` until the bot knows its home. The ones that waited too long are
    /// dropped, the bot cannot answer before it is on the server.
    pub fn push(&mut self, now: Instant, request: TeamspeakRequest) {
        let before = self.0.len();
        self.0
            .retain(|(at, _)| now.saturating_duration_since(*at) <= SUMMON_WAIT);
        let dropped = before - self.0.len();
        if dropped > 0 {
            warn!("{dropped} !summon waited too long for the bot to join the server, dropped");
        }
        self.0.push((now, request));
    }

    /// The bot knows its home: the first summon that did not wait too long brings it, the
    /// other senders hear it cannot come, it would be in two channels at once. The first
    /// sender's later summons get nothing, the bot comes to them.
    #[must_use]
    pub fn take(&mut self, now: Instant) -> Vec<TeamspeakRequest> {
        let mut first: Option<u16> = None;
        let mut done = Vec::new();
        for (at, request) in std::mem::take(&mut self.0) {
            let TeamspeakRequest::Summon {
                sender_id,
                reply_to,
                ..
            } = request
            else {
                done.push(request);
                continue;
            };
            if first.is_none() && now.saturating_duration_since(at) <= SUMMON_WAIT {
                first = Some(sender_id);
                done.push(request);
            } else if first != Some(sender_id) {
                done.push(TeamspeakRequest::SendMessage {
                    to: reply_to,
                    text: SUMMON_LATER.to_owned(),
                });
            }
        }
        done
    }
}

impl Drop for WaitingSummons {
    /// The client ends before it knew its home, e.g. the server refused it.
    fn drop(&mut self) {
        if !self.0.is_empty() {
            warn!(
                "{} !summon got no answer, the bot left before it reached its home",
                self.0.len()
            );
        }
    }
}

/// A `!summon` passed on by another bot, whose sender has `role` by the permissions of this
/// bot: a blocked sender is refused, an admin of this bot takes it from any channel.
pub fn relayed(role: Role, sender_id: u16, reply_to: ReplyTo) -> TeamspeakRequest {
    match role {
        Role::Blocked => TeamspeakRequest::SendMessage {
            to: reply_to,
            text: Denied::Blocked.to_string(),
        },
        Role::Admin | Role::User => TeamspeakRequest::Summon {
            sender_id,
            reply_to,
            admin: role == Role::Admin,
            relayed: true,
        },
    }
}

/// `home` is `None` until the client knows its home channel after connecting.
/// `Err` only when the command cannot leave the client, e.g. while tsclientlib reconnects.
/// A rejection by the server (missing permissions, flood protection) arrives later for each
/// returned `Sent`, the label names the command in the log.
pub fn execute(
    connection: &mut Connection,
    home: Option<ChannelId>,
    request: TeamspeakRequest,
) -> TeamspeakResult<Option<Sent>> {
    match request {
        TeamspeakRequest::SendMessage { to, text } => send_message(connection, to, &text).map(Some),
        TeamspeakRequest::Summon {
            sender_id,
            reply_to,
            admin,
            relayed,
        } => summon(connection, home, sender_id, reply_to, admin, relayed),
        TeamspeakRequest::Move(destination) => move_bot(connection, destination, home),
        TeamspeakRequest::SetDescription(text) => set_description(connection, &text),
        TeamspeakRequest::SetNickname(name) => set_nickname(connection, &name),
        TeamspeakRequest::SetAvatar(_) | TeamspeakRequest::SetSongAvatar(_) => {
            debug!("the avatar is set by the client, not here");
            Ok(None)
        }
    }
}

fn send_message(connection: &mut Connection, to: ReplyTo, text: &str) -> TeamspeakResult<Sent> {
    let handle = state(connection)?
        .send_message(to.into(), text)
        .send_with_result(connection)
        .map_err(request_error)?;
    Ok(Sent::new(handle, "a chat message"))
}

fn summon(
    connection: &mut Connection,
    home: Option<ChannelId>,
    sender_id: u16,
    reply_to: ReplyTo,
    admin: bool,
    relayed: bool,
) -> TeamspeakResult<Option<Sent>> {
    // Another bot told the sender this one comes, so it hears why not.
    let Some(home) = home else {
        warn!("!summon before the home channel is known, ignored");
        if !relayed {
            return Ok(None);
        }
        return send_message(connection, reply_to, SUMMON_LATER).map(Some);
    };
    let state = state(connection)?;
    let (Some(bot), Some(sender)) = (
        state.clients.get(&state.own_client),
        state.clients.get(&ClientId(sender_id)),
    ) else {
        debug!(
            "!summon from a client the bot cannot see (left, or in an unsubscribed channel), ignored"
        );
        if !relayed {
            return Ok(None);
        }
        return send_message(connection, reply_to, "I cannot see your channel").map(Some);
    };

    let decision = home::summon(bot.channel.0, home.0, sender.channel.0, admin);
    debug!(
        "!summon: bot in {}, home {}, sender in {}, admin {admin}: {decision:?}",
        bot.channel.0, home.0, sender.channel.0
    );
    match decision {
        Summon::Stay => Ok(None),
        Summon::Move(channel) => {
            let handle = bot
                .client_move(ChannelId(channel))
                .send_with_result(connection)
                .map_err(request_error)?;
            Ok(Some(Sent {
                refused: Some((reply_to, SUMMON_REFUSED)),
                ..Sent::new(handle, "moving to the sender's channel")
            }))
        }
        // Where the bot is stays with the people in that channel.
        Summon::Busy => send_message(connection, reply_to, "I am busy").map(Some),
    }
}

/// Moves the bot to its home or a channel from the config. Does nothing when the bot is
/// already there, the server would refuse it as "already member of channel".
fn move_bot(
    connection: &mut Connection,
    destination: Destination,
    home: Option<ChannelId>,
) -> TeamspeakResult<Option<Sent>> {
    let state = state(connection)?;
    let Some(bot) = state.clients.get(&state.own_client) else {
        debug!("move: the bot is not in the connection state, ignored");
        return Ok(None);
    };

    let target = match destination {
        Destination::Home => match home {
            Some(home) => home,
            None => {
                warn!("move home before the home channel is known, ignored");
                return Ok(None);
            }
        },
        Destination::Channel(channel) => {
            match home::resolve(Some(&channel), &channel_infos(state)) {
                Some(id) => ChannelId(id),
                None => {
                    // From the config, not from users, so it is safe to log.
                    warn!("move_to: channel {channel:?} not found on the server, ignored");
                    return Ok(None);
                }
            }
        }
    };
    if bot.channel == target {
        return Ok(None);
    }

    let handle = bot
        .client_move(target)
        .send_with_result(connection)
        .map_err(request_error)?;
    Ok(Some(Sent::new(handle, "moving the bot")))
}

/// An empty text clears the description. Needs `b_client_modify_own_description`.
fn set_description(connection: &mut Connection, text: &str) -> TeamspeakResult<Option<Sent>> {
    let state = state(connection)?;
    let Some(bot) = state.clients.get(&state.own_client) else {
        debug!("description: the bot is not in the connection state, ignored");
        return Ok(None);
    };
    if bot.description == text {
        return Ok(None);
    }
    let handle = bot
        .edit()
        .set_description(text)
        .send_with_result(connection)
        .map_err(request_error)?;
    Ok(Some(Sent::new(handle, "setting the description")))
}

/// The bot can only rename itself, so this goes through the connection, not a client.
/// tsclientlib keeps the new name for a reconnect. A name in use is refused by the server.
fn set_nickname(connection: &mut Connection, name: &str) -> TeamspeakResult<Option<Sent>> {
    let state = state(connection)?;
    if state
        .clients
        .get(&state.own_client)
        .is_some_and(|bot| bot.name == name)
    {
        return Ok(None);
    }
    let handle = state
        .client_update()
        .set_name(name)
        .send_with_result(connection)
        .map_err(request_error)?;
    Ok(Some(Sent::new(handle, "changing the nickname")))
}

fn state(connection: &Connection) -> TeamspeakResult<&tsclientlib::data::Connection> {
    connection.get_state().map_err(request_error)
}

fn request_error(source: tsclientlib::Error) -> TeamspeakError {
    TeamspeakError::Request(Box::new(source))
}
