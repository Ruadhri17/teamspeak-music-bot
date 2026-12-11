use tsclientlib::{ClientId, Invoker, MessageTarget, events::Event};

use crate::permissions::Role;

/// What happened to the client, in order: the bot's channel, connecting and the streams
/// heard to their end. Sent through an unbounded channel: the client never waits for the
/// bot (the sound would stop), nothing is lost, and the order holds, so a visit home in
/// between still clears the queue and a move comes before the end of a goodbye heard after
/// it. These are rare, people moving and songs ending, so the channel stays short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientEvent {
    /// The bot moved, or someone came to or left its channel.
    Channel(CurrentChannel),
    /// The bot connected or reconnected and knows its home channel. Comes after the first
    /// `Channel` of the connection.
    Connected,
    /// Every stream up to this one was heard to its end.
    Heard(u64),
}

/// A chat message in our own types, so the rest of the bot does not depend on tsclientlib.
/// Through a bounded channel: people write them, a flood is dropped rather than queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamspeakEvent {
    /// Chat message in the bot's channel, a private message or a poke to the bot.
    Message {
        reply_to: ReplyTo,
        author: Author,
        text: String,
    },
    /// Chat message on the server chat, which every bot of the fleet sees. The first bot on
    /// the server answers it, in private, see `roster::answers_server_chat`.
    ServerMessage { author: Author, text: String },
}

/// Who sent a message, as the client sees them when it arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    /// The client ID on the server, valid while they stay connected.
    pub id: u16,
    /// The identity of the client, the same in every connection, while `id` may go to
    /// someone else after they leave. `None` when the server does not send it.
    pub uid: Option<String>,
    pub name: String,
    pub role: Role,
    /// In `admin_groups` of the config file, see `PermissionsConfig::fleet_admin_groups`.
    pub fleet_admin: bool,
    /// `false` also when the bot cannot see the author's channel.
    pub in_bot_channel: bool,
    /// The author's channel, `None` when the bot cannot see it.
    pub channel: Option<u64>,
}

/// Where the bot is right now, sent again whenever it moves or someone comes or leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CurrentChannel {
    pub id: u64,
    pub at_home: bool,
    /// Other people in the channel, without the bot and server query clients.
    pub others: usize,
}

/// Where an answer goes: the same place the message came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyTo {
    Channel,
    /// Private chat with the client of this ID.
    Client(u16),
}

impl From<ReplyTo> for MessageTarget {
    fn from(reply_to: ReplyTo) -> Self {
        match reply_to {
            ReplyTo::Channel => MessageTarget::Channel,
            ReplyTo::Client(id) => MessageTarget::Client(ClientId(id)),
        }
    }
}

/// Returns `None` for events the bot does not react to, including its own messages.
/// `author` looks up the role and channel of the one who wrote the message.
pub fn translate(
    event: &Event,
    bot_id: ClientId,
    author: impl FnOnce(&Invoker) -> Author,
) -> Option<TeamspeakEvent> {
    match event {
        Event::Message {
            target,
            invoker,
            message,
        } if invoker.id != bot_id => {
            let (author, text) = (author(invoker), message.clone());
            let reply_to = match target {
                MessageTarget::Channel => ReplyTo::Channel,
                // Replies to a poke go to the private chat, pokes are limited to 100 characters.
                MessageTarget::Client(_) | MessageTarget::Poke(_) => ReplyTo::Client(invoker.id.0),
                MessageTarget::Server => {
                    return Some(TeamspeakEvent::ServerMessage { author, text });
                }
            };
            Some(TeamspeakEvent::Message {
                reply_to,
                author,
                text,
            })
        }
        _ => None,
    }
}
