use super::parse::{err, ok};
use std::num::NonZeroU8;

use crate::{
    commands::{Command, CommandError},
    config::{BotNumber, Volume},
};

#[test]
fn simple_commands() {
    let cases = [
        ("!pause", Command::Pause),
        ("!resume", Command::Resume),
        ("!next", Command::Next),
        ("!skip", Command::Next),
        ("!current", Command::Current),
        ("!summon", Command::Summon(None)),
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

#[test]
fn summon_takes_a_bot_by_its_name_or_number() {
    let bot2 = Some(BotNumber::from(NonZeroU8::new(2).unwrap()));
    for text in ["!summon bot2", "!summon Bot2", "!summon BOT2", "!summon 2"] {
        assert_eq!(ok(text), Command::Summon(bot2), "{text}");
    }
}

#[test]
fn summon_refuses_anything_but_one_bot() {
    for text in [
        "!summon here",
        "!summon bot",
        "!summon bot0",
        "!summon 0",
        "!summon bot256",
        "!summon bot2 bot3",
        "!summon botx",
        "!summon +2",
        "!summon bot+2",
    ] {
        assert_eq!(err(text), CommandError::Usage("!summon [number]"), "{text}");
    }
}

#[test]
fn bot_list_shows_the_bots_and_anything_else_gets_its_usage() {
    assert_eq!(ok("!bot list"), Command::BotList);
    for text in ["!bot", "!bot help", "!bot list all", "!bot add"] {
        assert_eq!(err(text), CommandError::Usage("!bot list"), "{text}");
    }
}

#[test]
fn summon_refuses_a_name_with_letters_outside_ascii() {
    for text in ["!summon ööö", "!summon bö2", "!summon 2ö"] {
        assert_eq!(err(text), CommandError::Usage("!summon [number]"), "{text}");
    }
}
