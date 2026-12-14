//! The harness of the system tests: a TeamSpeak server and the bot run in containers that
//! live only while one test runs, and listeners, TeamSpeak clients on the host that talk to
//! the bot like people would.
//!
//! `just system-test` builds the bot and its image (see tests/images/bot.Dockerfile), tagged
//! for this run alone, and then runs the tests. `TESTCONTAINERS_COMMAND=keep` keeps the
//! containers of a run for a look afterwards.
//!
//! A fresh server allows a client about 9 quick messages before it refuses more as
//! flooding, the bot's replies count for the bot. A test that sends more fails with no
//! answer from the bot, after a line `the server refused a message: ClientIsFlooding`.

mod bot;
mod ear;
mod listener;
mod logs;
mod server;
mod stack;

use std::time::Duration;

use md5::{Digest, Md5};

pub use bot::Bot;
pub use listener::{Avatar, Chat, Heard, Listener};
pub use server::Server;
pub use stack::Stack;

/// How long a server or the bot may take to come up, a listener to connect, and the bot
/// to join or to start playing.
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// How long the bot may take to answer.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// How far the song of a `!current` answer has played, e.g. 62 s for
/// `tone (local file, 1:02, paused)`. Panics on an answer with no such time, like
/// `nothing is playing`.
pub fn played(current: &str) -> Duration {
    let clock = current
        .rsplit_once('(')
        .and_then(|(_, details)| details.split(", ").nth(1))
        .and_then(|time| time.split([' ', ')']).next())
        .unwrap_or_else(|| panic!("no time in the answer to !current: {current}"));
    clock
        .split(':')
        .try_fold(0, |seconds: u64, part| {
            Some(seconds * 60 + part.parse::<u64>().ok()?)
        })
        .map(Duration::from_secs)
        .unwrap_or_else(|| panic!("not a time in the answer to !current: {current}"))
}

/// The MD5 of `bytes` in lowercase hex, as TeamSpeak names an avatar.
pub fn md5_hex(bytes: &[u8]) -> String {
    format!("{:x}", Md5::digest(bytes))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::played;

    #[test]
    fn played_reads_the_time_of_current() {
        assert_eq!(played("tone (local file, 0:03)"), Duration::from_secs(3));
        assert_eq!(
            played("a (b) (local file, 1:02, paused)"),
            Duration::from_secs(62)
        );
        assert_eq!(
            played("x (YouTube, 1:00:05 / 2:00:00)"),
            Duration::from_secs(3605)
        );
    }

    #[test]
    #[should_panic(expected = "no time")]
    fn played_refuses_an_answer_without_a_time() {
        played("nothing is playing");
    }
}
