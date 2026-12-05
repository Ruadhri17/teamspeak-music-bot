use super::parse::{err, ok};
use crate::commands::{Command, CommandError};

#[test]
fn config_list() {
    assert_eq!(ok("!config list"), Command::ConfigList { section: None });
    assert_eq!(
        ok("!config list audio"),
        Command::ConfigList {
            section: Some("audio".into())
        }
    );
    assert_eq!(
        err("!config list audio paths"),
        CommandError::Usage("!config list [section]")
    );
}

#[test]
fn config_get() {
    assert_eq!(
        ok("!config get audio.bitrate"),
        Command::ConfigGet {
            key: "audio.bitrate".into()
        }
    );
    assert_eq!(
        err("!config get"),
        CommandError::Usage("!config get <section.key>")
    );
}

#[test]
fn config_set_keeps_spaces_in_value() {
    assert_eq!(
        ok("!config set teamspeak.description drag me to your channel"),
        Command::ConfigSet {
            key: "teamspeak.description".into(),
            value: "drag me to your channel".into()
        }
    );
}

#[test]
fn config_set_needs_key_and_value() {
    let usage = CommandError::Usage("!config set <section.key> <value>");
    assert_eq!(err("!config set"), usage);
    assert_eq!(err("!config set audio.bitrate"), usage);
}

#[test]
fn config_reload() {
    assert_eq!(ok("!config reload"), Command::ConfigReload);
}

#[test]
fn unknown_config_command() {
    assert_eq!(
        err("!config delete x"),
        CommandError::UnknownCommand("!config list|get|set|reload|help")
    );
}
