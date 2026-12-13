//! The harness of the system tests: a TeamSpeak server and the bot run in containers that
//! live only while one test runs, and listeners, TeamSpeak clients on the host that talk to
//! the bot like people would.
//!
//! `just system-test` builds the bot and its image (`tsmusic-test-bot`, see
//! tests/images/bot.Dockerfile) and then runs the tests. `TESTCONTAINERS_COMMAND=keep`
//! keeps the containers of a run for a look afterwards.

mod bot;
mod listener;
mod logs;
mod server;
mod stack;

use std::time::Duration;

pub use bot::Bot;
pub use listener::{Heard, Listener};
pub use server::Server;
pub use stack::Stack;

/// How long a server or the bot may take to come up, also a listener to connect.
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// How long the bot may take to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
