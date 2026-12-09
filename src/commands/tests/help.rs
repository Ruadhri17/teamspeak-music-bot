use crate::commands::{
    COMMANDS, CONFIG_HELP, Command, CommandError, GENERAL_HELP, GET_USAGE, JUMP_USAGE, LIST_USAGE,
    PICK_USAGE, PLAY_HELP, PLAY_USAGE, QUEUE_HELP, REMOVE_USAGE, SEARCH_USAGE, SET_USAGE,
    SHOW_USAGE, VOLUME_USAGE,
};

use super::parse::{err, ok};

#[test]
fn help_keyword_and_flag_show_help() {
    for (command, help) in [("!queue", QUEUE_HELP), ("!config", CONFIG_HELP)] {
        for word in ["help", "--help"] {
            assert_eq!(
                ok(&format!("{command} {word}")),
                Command::Help(help),
                "{command} {word}"
            );
        }
    }
}

#[test]
fn bare_config_shows_its_help() {
    assert_eq!(ok("!config"), Command::Help(CONFIG_HELP));
}

#[test]
fn play_help_flag_shows_play_help() {
    assert_eq!(ok("!play help"), Command::Help(PLAY_HELP));
    assert_eq!(ok("!play --help"), Command::Help(PLAY_HELP));
    assert_eq!(ok("!play --album --help"), Command::Help(PLAY_HELP));
    assert_eq!(
        ok("!play --source youtube --help x"),
        Command::Help(PLAY_HELP)
    );
}

#[test]
fn help_after_the_phrase_start_is_searched() {
    assert!(matches!(ok("!play --track help"), Command::Add { .. }));
    assert!(matches!(ok("!play help me"), Command::Add { .. }));
    assert!(matches!(
        ok("!play the beatles --help"),
        Command::Add { .. }
    ));
}

#[test]
fn help_with_extra_words_is_not_help() {
    assert!(Command::parse("!queue help me").unwrap().is_err());
    assert!(Command::parse("!config --help now").unwrap().is_err());
}

#[test]
fn help_lists_the_same_usage_as_the_errors() {
    assert!(PLAY_HELP.contains(PLAY_USAGE));
    for usage in [
        PLAY_USAGE,
        SEARCH_USAGE,
        PICK_USAGE,
        SHOW_USAGE,
        REMOVE_USAGE,
        JUMP_USAGE,
        VOLUME_USAGE,
    ] {
        assert!(GENERAL_HELP.contains(usage), "{usage}");
    }
    for usage in [SHOW_USAGE, REMOVE_USAGE, JUMP_USAGE] {
        assert!(QUEUE_HELP.contains(usage), "{usage}");
    }
    for usage in [LIST_USAGE, GET_USAGE, SET_USAGE] {
        assert!(CONFIG_HELP.contains(usage), "{usage}");
    }
}

#[test]
fn general_help_names_every_command() {
    let named: Vec<&str> = GENERAL_HELP
        .lines()
        .filter_map(|line| line.split(' ').next())
        .flat_map(|first| first.split('|'))
        .collect();
    for command in COMMANDS.iter().filter(|command| **command != "!help") {
        assert!(named.contains(command), "{command}");
    }
    for command in named.iter().filter(|word| word.starts_with('!')) {
        assert!(COMMANDS.contains(command), "{command}");
    }
}

#[test]
fn every_command_with_a_letter_missing_gets_a_suggestion() {
    for command in COMMANDS {
        let typo = &command[..command.len() - 1];
        assert_eq!(err(typo), CommandError::DidYouMean(command), "{typo}");
    }
}

#[test]
fn help_fits_one_chat_message() {
    for help in [GENERAL_HELP, PLAY_HELP, QUEUE_HELP, CONFIG_HELP] {
        assert!(help.is_ascii(), "{help}");
        assert!(help.len() < 1024, "{help}");
        assert!(!help.starts_with('\n') && !help.ends_with('\n'), "{help}");
    }
}

#[test]
fn general_help_shows_every_command() {
    assert_eq!(ok("!help"), Command::Help(GENERAL_HELP));
    assert_eq!(ok("!help me please"), Command::Help(GENERAL_HELP));
    assert_eq!(ok("  !help  "), Command::Help(GENERAL_HELP));
}

#[test]
fn help_typo_gets_a_suggestion() {
    assert_eq!(err("!hlep"), CommandError::DidYouMean("!help"));
    assert_eq!(err("!Help"), CommandError::DidYouMean("!help"));
    assert_eq!(Command::parse("help"), None);
}
