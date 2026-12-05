use super::parse::{err, ok};
use crate::{
    commands::{Command, CommandError},
    config::Volume,
};

#[test]
fn simple_commands() {
    let cases = [
        ("!pause", Command::Pause),
        ("!resume", Command::Resume),
        ("!next", Command::Next),
        ("!skip", Command::Next),
        ("!current", Command::Current),
        ("!summon", Command::Summon),
        ("!ping", Command::Ping),
    ];
    for (text, command) in cases {
        assert_eq!(ok(text), command, "{text}");
    }
}

#[test]
fn simple_commands_reject_extra_words_with_their_usage() {
    let cases = [
        ("!pause now", "!pause"),
        ("!resume x", "!resume"),
        ("!next 2", "!next|!skip"),
        ("!skip please", "!next|!skip"),
        ("!current x", "!current"),
        ("!summon here", "!summon"),
        ("!ping pong", "!ping"),
    ];
    for (text, usage) in cases {
        assert_eq!(err(text), CommandError::Usage(usage), "{text}");
    }
}

#[test]
fn volume_shows_or_sets() {
    assert_eq!(ok("!volume"), Command::Volume(None));
    for (text, percent) in [("0", 0), ("35", 35), ("100", 100), ("40%", 40)] {
        assert_eq!(
            ok(&format!("!volume {text}")),
            Command::Volume(Some(Volume::new(percent).unwrap())),
            "{text}"
        );
    }
}

#[test]
fn volume_outside_the_scale_shows_the_usage() {
    for text in ["101", "-5", "loud", "50.5", "%", "1000", "5%%", "50 60"] {
        assert_eq!(
            err(&format!("!volume {text}")),
            CommandError::Usage("!volume [0-100]"),
            "{text}"
        );
    }
}
