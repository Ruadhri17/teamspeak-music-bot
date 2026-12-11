use crate::commands::{Command, CommandError};

pub fn ok(text: &str) -> Command {
    Command::parse(text).unwrap().unwrap()
}

pub fn err(text: &str) -> CommandError {
    Command::parse(text).unwrap().unwrap_err()
}

#[test]
fn normal_chat_is_not_a_command() {
    assert_eq!(Command::parse("hi, what are we playing?"), None);
    assert_eq!(Command::parse(""), None);
    assert_eq!(Command::parse("   "), None);
}

#[test]
fn words_far_from_every_command_are_ignored() {
    for text in [
        "!stop",
        "!list",
        "!vol 50",
        "!song add x",
        "!music summon",
        "!so",
        "!",
        "play x",
        "plya x",
    ] {
        assert_eq!(Command::parse(text), None, "{text}");
    }
}

#[test]
fn command_with_a_typo_gets_a_suggestion() {
    let cases = [
        ("!paly x", "!play"),
        ("!pla", "!play"),
        ("!plays x", "!play"),
        ("!Play x", "!play"),
        ("!PAUSE", "!pause"),
        ("!qeue", "!queue"),
        ("!queu remove 1", "!queue"),
        ("!sumon", "!summon"),
        ("!curent", "!current"),
        ("!volme 30", "!volume"),
        ("!confg list", "!config"),
    ];
    for (text, command) in cases {
        assert_eq!(err(text), CommandError::DidYouMean(command), "{text}");
    }
}

#[test]
fn suggestion_never_repeats_the_typed_text() {
    let message = err("!paly <script>").to_string();
    assert_eq!(message, "unknown command, did you mean !play?");
}

#[test]
fn multi_byte_typo_counts_as_one_character() {
    assert_eq!(err("!pląy"), CommandError::DidYouMean("!play"));
    assert_eq!(Command::parse("!płąy"), None);
}

#[test]
fn command_must_be_the_first_word() {
    assert_eq!(Command::parse("play it !play x"), None);
}

#[test]
fn extra_whitespace_is_ignored() {
    assert_eq!(ok("  !pause  "), Command::Pause);
    assert_eq!(ok("\t!next"), Command::Next);
}

#[test]
fn error_messages_are_ascii_and_short() {
    let errors = [
        err("!pause now"),
        err("!play"),
        err("!play --sorce youtube x"),
        err("!play --source"),
        err("!play --source local --source youtube x"),
        err("!play --album --playlist x"),
        err("!play --source deezer x"),
        err("!play --album https://youtu.be/5NV6Rdv1a3I"),
        err("!queue remove 0"),
        err("!queue shuffle"),
        err("!paly x"),
    ];
    for error in errors {
        let message = error.to_string();
        assert!(message.is_ascii(), "{message}");
        assert!(message.len() < 100, "{message}");
    }
}
