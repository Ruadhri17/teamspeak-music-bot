use std::num::NonZeroUsize;

use crate::chat;

/// Shown on the chat as it is, so every message is short and says how to fix it.
/// Words the user typed go through `chat::escape`, so they cannot format the reply.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// A command with words after it (`!queue`, `!config`) that it does not know.
    #[error("unknown command, try: {0}")]
    UnknownCommand(&'static str),

    /// An unknown command one typo away from a known one, e.g. `!paus`.
    #[error("unknown command, did you mean {0}?")]
    DidYouMean(&'static str),

    /// Known command, wrong arguments.
    #[error("usage: {0}")]
    Usage(&'static str),

    #[error("unknown flag {}, try: --source, --track, --album, --playlist", chat::escape(.0))]
    UnknownFlag(String),

    #[error("{0} needs a value")]
    MissingValue(&'static str),

    #[error("{0} is given more than once")]
    RepeatedFlag(&'static str),

    #[error("use only one of --track, --album, --playlist")]
    ConflictingKinds,

    /// A link says where it is from and what it points to, a flag could only disagree.
    #[error("flags are only for search phrases, add a link without them")]
    FlagsWithLink,

    #[error("!search finds songs and radio stations, add an album or a playlist with !play")]
    SearchKind,

    #[error("!search takes a phrase, add a link with !play")]
    SearchLink,

    #[error("unknown source {}, try: tidal, spotify, youtube, soundcloud, local, radio", chat::escape(.0))]
    UnknownSource(String),

    #[error("{} is not a positive number", chat::escape(.0))]
    InvalidNumber(String),

    #[error("a range starts at the smaller number, try {to}..{from}")]
    ReversedRange {
        from: NonZeroUsize,
        to: NonZeroUsize,
    },
}
