//! The bot's home channel and the decision for `!summon`.
//!
//! Works on plain channel IDs and names, so it is tested without a server.

use crate::config::ChannelRef;

/// What the client needs to know about one channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelInfo<'a> {
    pub id: u64,
    /// 0 for a top-level channel.
    pub parent: u64,
    pub name: &'a str,
    pub is_default: bool,
}

/// The home channel from the config, or the server's default channel when it is not set.
/// `None` when the configured channel does not exist.
pub fn resolve(configured: Option<&ChannelRef>, channels: &[ChannelInfo]) -> Option<u64> {
    match configured {
        Some(ChannelRef::Id(id)) => channels.iter().any(|c| c.id == *id).then_some(*id),
        Some(ChannelRef::Name(path)) => find_path(path, channels),
        None => channels.iter().find(|c| c.is_default).map(|c| c.id),
    }
}

/// The channel tsclientlib joins after a reconnect. It keeps every move of the bot as
/// `/<id>`, a channel path from the config before the first move is not read.
pub fn rejoined(path: &str) -> Option<u64> {
    path.strip_prefix('/')?.parse().ok()
}

/// `Parent/Channel`, each part matched exactly from the top level down.
fn find_path(path: &str, channels: &[ChannelInfo]) -> Option<u64> {
    path.split('/').try_fold(0, |parent, name| {
        channels
            .iter()
            .find(|c| c.parent == parent && c.name == name)
            .map(|c| c.id)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Summon {
    /// The sender is already in the bot's channel.
    Stay,
    /// The bot goes to the sender's channel: it is at home, or an admin called it.
    Move(u64),
    /// The bot is in someone else's channel.
    Busy,
}

/// An admin takes the bot from any channel, others only from its home.
pub fn summon(bot: u64, home: u64, sender: u64, admin: bool) -> Summon {
    if sender == bot {
        Summon::Stay
    } else if admin || bot == home {
        Summon::Move(sender)
    } else {
        Summon::Busy
    }
}
