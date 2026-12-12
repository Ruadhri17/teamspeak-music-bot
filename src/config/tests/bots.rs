use std::{fs, num::NonZeroU8, os::unix::fs::PermissionsExt};

use tempfile::TempDir;

use super::cause;
use crate::config::{
    BotNumber, ChannelRef, ConfigError, Destination, Edit, GroupRef, Reach, Set, Sound, bots,
    location::ConfigLocation,
};

fn bot(number: u8) -> BotNumber {
    BotNumber::from(NonZeroU8::new(number).unwrap())
}

fn setup(config: &str, bots: &[(u8, &str)]) -> (TempDir, ConfigLocation) {
    let dir = tempfile::tempdir().unwrap();
    let location = ConfigLocation::new(dir.path().join("config.toml")).unwrap();
    fs::write(location.file_path(), config).unwrap();
    for &(number, text) in bots {
        let path = location.bot_file(bot(number));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    (dir, location)
}

#[test]
fn bots_are_named_from_one() {
    let names: Vec<String> = BotNumber::all(NonZeroU8::new(3).unwrap())
        .map(|bot| bot.to_string())
        .collect();
    assert_eq!(names, ["bot1", "bot2", "bot3"]);
    assert_eq!(BotNumber::FIRST, bot(1));
    assert_eq!(bot(2).file_name(), "bot2.toml");
}

#[test]
fn the_file_of_a_bot_is_in_the_folder_of_bots() {
    let (dir, location) = setup("", &[]);
    assert_eq!(
        location.bot_file(bot(4)),
        dir.path().join("bots").join("bot4.toml")
    );
}

#[test]
fn a_bot_without_its_file_has_the_config_file() {
    let (_dir, location) = setup("[teamspeak]\nnickname = \"Music\"\n", &[]);
    let mut expected = location.load().unwrap();
    expected.teamspeak.nickname = "Music 2".into();
    assert_eq!(location.for_bot(bot(2)).load().unwrap(), expected);
}

#[test]
fn a_bot_after_the_first_without_its_own_nickname_gets_its_number() {
    let (_dir, location) = setup(
        "[teamspeak]\nnickname = \"Music\"\n",
        &[
            (2, "[teamspeak]\nnickname = \"Second\"\n"),
            (3, "[audio]\ndefault_volume = 10\n"),
        ],
    );
    let nickname = |n| location.for_bot(bot(n)).load().unwrap().teamspeak.nickname;
    assert_eq!(nickname(1), "Music");
    assert_eq!(nickname(2), "Second");
    assert_eq!(nickname(3), "Music 3");
    assert_eq!(nickname(4), "Music 4");
    assert_eq!(location.load().unwrap().teamspeak.nickname, "Music");
}

#[test]
fn id_puts_the_number_of_each_bot_in_its_texts() {
    let (_dir, location) = setup(
        "[teamspeak]\nnickname = \"Music{id} - {{live}}\"\ndescription = \"Bot {id}\"\n\n\
         [events.on_disconnect]\nmessage = \"bot {id} leaves\"\n",
        &[
            (3, "[teamspeak]\nnickname = \"Third {id}\"\n"),
            (4, "[audio]\ndefault_volume = 10\n"),
        ],
    );
    let config = |n| location.for_bot(bot(n)).load().unwrap();
    let first = config(1);
    let second = config(2);

    assert_eq!(first.teamspeak.nickname, "Music1 - {live}");
    assert_eq!(second.teamspeak.nickname, "Music2 - {live}");
    assert_eq!(config(3).teamspeak.nickname, "Third 3");
    assert_eq!(config(4).teamspeak.nickname, "Music4 - {live}");
    assert_eq!(second.teamspeak.description, "Bot 2");
    assert_eq!(
        second.events.on_disconnect.message.as_deref(),
        Some("bot 2 leaves")
    );
}

#[test]
fn double_braces_are_single_in_the_description_and_the_disconnect_message() {
    let (_dir, location) = setup(
        "[teamspeak]\ndescription = \"Bot {{live}}\"\n\n[events.on_disconnect]\n\
         message = \"bye {{now}}\"\n",
        &[],
    );
    for n in [1, 2] {
        let config = location.for_bot(bot(n)).load().unwrap();
        assert_eq!(config.teamspeak.description, "Bot {live}");
        assert_eq!(
            config.events.on_disconnect.message.as_deref(),
            Some("bye {now}")
        );
    }
}

#[test]
fn a_nickname_without_id_gets_the_number_after_its_braces_are_single() {
    let (_dir, location) = setup("[teamspeak]\nnickname = \"Music {{live}}\"\n", &[]);
    let nickname = |n| location.for_bot(bot(n)).load().unwrap().teamspeak.nickname;

    assert_eq!(nickname(1), "Music {live}");
    assert_eq!(nickname(2), "Music {live} 2");
}

#[test]
fn a_numbered_nickname_fits_the_limit() {
    let long = "x".repeat(30);
    let numbered = bots::numbered(&long, bot(12));
    assert_eq!(numbered, format!("{} 12", "x".repeat(27)));
    assert_eq!(bots::numbered("Music Bot", bot(2)), "Music Bot 2");
    let spaced = format!("{} y", "x".repeat(26));
    assert_eq!(
        bots::numbered(&spaced, bot(12)),
        format!("{} 12", "x".repeat(26))
    );
}

#[test]
fn the_admins_of_the_config_file_are_the_admins_of_the_fleet() {
    let (_dir, location) = setup(
        "[permissions]\nadmin_groups = [\"Admin\"]\n",
        &[(2, "[permissions]\nadmin_groups = [\"DJ\"]\n")],
    );
    let admins = |groups: &[&str]| -> Vec<GroupRef> {
        groups
            .iter()
            .map(|&name| GroupRef::Name(name.into()))
            .collect()
    };
    let second = location.for_bot(bot(2)).load().unwrap().permissions;
    assert_eq!(second.admin_groups, admins(&["DJ"]));
    assert_eq!(second.fleet_admin_groups, admins(&["Admin"]));
    for config in [
        location.load().unwrap(),
        location.for_bot(bot(1)).load().unwrap(),
    ] {
        assert_eq!(config.permissions.admin_groups, admins(&["Admin"]));
        assert_eq!(config.permissions.fleet_admin_groups, admins(&["Admin"]));
    }
}

#[test]
fn the_file_of_a_bot_overrides_its_keys() {
    let (_dir, location) = setup(
        "[teamspeak]\nnickname = \"Music\"\n\n[audio]\ndefault_volume = 30\nbitrate = 64\n",
        &[(2, "[teamspeak]\nnickname = \"Second\"\n")],
    );
    let second = location.for_bot(bot(2)).load().unwrap();
    assert_eq!(second.teamspeak.nickname, "Second");
    assert_eq!(second.audio.default_volume.get(), 30);
    assert_eq!(second.audio.bitrate.get(), 64);
    let first = location.for_bot(bot(1)).load().unwrap();
    assert_eq!(first.teamspeak.nickname, "Music");
}

#[test]
fn an_event_section_of_a_bot_replaces_the_whole_section() {
    let (_dir, location) = setup(
        "[events.on_idle]\ndelay = \"5m\"\nmessage = \"Bye\"\nmove_to = \"home\"\n",
        &[(2, "[events.on_idle]\ndelay = \"1m\"\n")],
    );
    let base = location.load().unwrap();
    assert_eq!(base.events.on_idle.move_to, Some(Destination::Home));
    let idle = location.for_bot(bot(2)).load().unwrap().events.on_idle;
    assert_eq!(idle.delay.as_secs(), 60);
    assert_eq!(idle.message, None);
    assert_eq!(idle.move_to, None);
}

#[test]
fn an_event_section_of_a_bot_keeps_the_other_events() {
    let (_dir, location) = setup(
        "[events.on_connect]\nmessage = \"Hi\"\n\n[events.on_idle]\ndelay = \"5m\"\n",
        &[(2, "[events.on_idle]\ndelay = \"1m\"\n")],
    );
    let events = location.for_bot(bot(2)).load().unwrap().events;
    assert!(events.on_connect.message.is_some());
    assert_eq!(events.on_idle.delay.as_secs(), 60);
}

#[test]
fn a_value_of_a_bot_replaces_an_inline_table() {
    let (_dir, location) = setup(
        "[events.on_alone]\ndelay = \"1m\"\nmove_to = { channel = 22 }\n",
        &[(2, "[events.on_alone]\ndelay = \"1m\"\nmove_to = \"home\"\n")],
    );
    let alone = location.for_bot(bot(2)).load().unwrap().events.on_alone;
    assert_eq!(alone.move_to, Some(Destination::Home));
}

#[test]
fn a_shared_key_in_the_file_of_a_bot_is_refused() {
    for (text, key) in [
        ("[audio]\nbitrate = 64\n", "audio.bitrate"),
        ("[fleet]\nbots = 2\n", "fleet.bots"),
        (
            "[sources.youtube]\nplayer_clients = []\n",
            "sources.youtube.player_clients",
        ),
        (
            "[teamspeak]\nidentity_file = \"other.toml\"\n",
            "teamspeak.identity_file",
        ),
    ] {
        let (_dir, location) = setup("", &[(2, text)]);
        let err = location.for_bot(bot(2)).load().unwrap_err();
        assert!(
            matches!(&err, ConfigError::Shared { path, key: found }
                if found == key && *path == location.bot_file(bot(2))),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            format!(
                "{key} in {} is the same for all bots, set it in the config file",
                location.bot_file(bot(2)).display()
            )
        );
    }
}

#[test]
fn a_wrong_value_in_the_file_of_a_bot_names_its_line() {
    let (_dir, location) = setup("", &[(3, "[audio]\n\ndefault_volume = \"loud\"\n")]);
    let err = location.for_bot(bot(3)).load().unwrap_err();
    assert!(
        matches!(&err, ConfigError::Parse { path, .. } if *path == location.bot_file(bot(3))),
        "{err:?}"
    );
    assert!(cause(&err).contains("line 3"), "{}", cause(&err));
}

#[test]
fn an_unknown_key_in_the_file_of_a_bot_is_refused() {
    let (_dir, location) = setup("", &[(2, "[queue]\ncolour = 1\n")]);
    let err = location.for_bot(bot(2)).load().unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
}

#[test]
fn a_rule_broken_by_both_files_names_both() {
    let (_dir, location) = setup(
        "[audio]\nmax_volume = 50\n",
        &[(2, "[audio]\ndefault_volume = 80\n")],
    );
    let err = location.for_bot(bot(2)).load().unwrap_err();
    assert!(
        matches!(&err, ConfigError::InvalidTogether { path, base, .. }
            if *path == location.bot_file(bot(2)) && base == location.file_path()),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        format!(
            "invalid config file {} with {}",
            location.bot_file(bot(2)).display(),
            location.file_path().display()
        )
    );
    assert!(cause(&err).starts_with("audio.default_volume"), "{err:?}");
}

#[test]
fn an_error_of_the_config_file_names_the_config_file() {
    let (_dir, location) = setup("[queue]\nshow_page_size = 40\n", &[(2, "")]);
    let err = location.for_bot(bot(2)).load().unwrap_err();
    assert!(
        matches!(&err, ConfigError::Invalid { path, .. } if path == location.file_path()),
        "{err:?}"
    );
}

#[test]
fn a_relative_sound_of_a_bot_is_relative_to_the_config_file() {
    let (dir, location) = setup(
        "",
        &[(2, "[events.on_connect]\nsound = \"sounds/hi.wav\"\n")],
    );
    let config = location.for_bot(bot(2)).load().unwrap();
    assert_eq!(
        config.events.on_connect.sound,
        Some(Sound::File(dir.path().join("sounds/hi.wav")))
    );
}

#[test]
fn a_key_of_a_lone_bot_without_its_file_goes_to_the_config_file() {
    let (_dir, location) = setup("", &[]);
    let set = location
        .for_bot(bot(1))
        .set("teamspeak.nickname", "Music", false)
        .unwrap();
    assert_eq!(set.edit.to, None);
    assert_eq!(set.edit.text, "[teamspeak]\nnickname = \"Music\"\n");
    assert_eq!(set.config.teamspeak.nickname, "Music");
    assert_eq!(set.reach, Reach::Lone);
}

#[test]
fn a_key_of_a_bot_with_its_file_goes_to_its_file() {
    let config = "[teamspeak]\nnickname = \"Music\"\n";
    let (_dir, location) = setup(config, &[(1, "[queue]\nshow_page_size = 10  # mine\n")]);
    let location = location.for_bot(bot(1));
    let set = location.set("teamspeak.nickname", "First", false).unwrap();
    assert_eq!(set.edit.to, Some(bot(1)));
    assert_eq!(
        set.edit.text,
        "[queue]\nshow_page_size = 10  # mine\n\n[teamspeak]\nnickname = \"First\"\n"
    );
    assert_eq!(set.config.teamspeak.nickname, "First");
    assert_eq!(set.reach, Reach::Bot(bot(1)));
    location.save(&set.edit).unwrap();
    assert_eq!(fs::read_to_string(location.file_path()).unwrap(), config);
    assert_eq!(location.load().unwrap().teamspeak.nickname, "First");
}

#[test]
fn a_key_of_a_bot_in_a_fleet_goes_to_a_new_file_of_the_bot() {
    let (dir, location) = setup("[fleet]\nbots = 3\n", &[]);
    let location = location.for_bot(bot(2));
    let set = location.set("audio.default_volume", "20", false).unwrap();
    assert_eq!(set.edit.to, Some(bot(2)));
    location.save(&set.edit).unwrap();
    let mode = |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir.path().join("bots")), 0o750);
    assert_eq!(mode(&location.bot_file(bot(2))), 0o640);
    assert_eq!(location.load().unwrap().audio.default_volume.get(), 20);
    assert_eq!(
        fs::read_to_string(location.file_path()).unwrap(),
        "[fleet]\nbots = 3\n"
    );
}

#[test]
fn a_key_of_an_event_brings_the_rest_of_its_section_to_the_file_of_the_bot() {
    let (_dir, location) = setup(
        "[events.on_idle]\ndelay = \"10m\"\nmove_to = { channel = 22 }\n\n[events.on_connect]\nmessage = \"Hi\"\n",
        &[(2, "[teamspeak]\nnickname = \"Second\"\n")],
    );
    let location = location.for_bot(bot(2));
    let set = location.set("events.on_idle.delay", "5m", false).unwrap();
    assert_eq!(set.edit.to, Some(bot(2)));
    let idle = &set.config.events.on_idle;
    assert_eq!(idle.delay.as_secs(), 300);
    assert_eq!(idle.move_to, Some(Destination::Channel(ChannelRef::Id(22))));
    location.save(&set.edit).unwrap();
    let set = location
        .set("events.on_idle.message", "Bye", false)
        .unwrap();
    let idle = &set.config.events.on_idle;
    assert_eq!(idle.delay.as_secs(), 300);
    assert!(idle.message.is_some());
    assert!(
        set.edit
            .text
            .starts_with("[teamspeak]\nnickname = \"Second\"\n")
    );
    assert!(set.config.events.on_connect.message.is_some());
}

#[test]
fn a_key_of_an_event_keeps_the_section_the_bot_has() {
    let (_dir, location) = setup(
        "[events.on_idle]\ndelay = \"10m\"\nmove_to = \"home\"\n",
        &[(2, "[events.on_idle]\ndelay = \"1m\"\n")],
    );
    let set = location
        .for_bot(bot(2))
        .set("events.on_idle.message", "Bye", false)
        .unwrap();
    let idle = &set.config.events.on_idle;
    assert_eq!(idle.delay.as_secs(), 60);
    assert_eq!(idle.move_to, None);
    assert!(idle.message.is_some());
}

#[test]
fn a_shared_key_goes_to_the_config_file_for_all_bots() {
    let (_dir, location) = setup("[fleet]\nbots = 2\n", &[(2, "")]);
    let set = location
        .for_bot(bot(2))
        .set("audio.bitrate", "64", false)
        .unwrap();
    assert_eq!(set.edit.to, None);
    assert_eq!(
        set.edit.text,
        "[fleet]\nbots = 2\n\n[audio]\nbitrate = 64\n"
    );
    assert_eq!(
        set.reach,
        Reach::All {
            own_values: Vec::new()
        }
    );
}

#[test]
fn a_key_set_for_all_bots_names_the_bots_that_keep_their_own() {
    let (_dir, location) = setup(
        "[fleet]\nbots = 3\n",
        &[
            (2, "[teamspeak]\nnickname = \"Second\"\n"),
            (3, "[events.on_connect]\nmessage = \"Hi\"\n"),
            (4, "[teamspeak]\nnickname = \"Fourth\"\n"),
        ],
    );
    let location = location.for_bot(bot(1));
    let own_values = |key: &str, value: &str| match location.set(key, value, true).unwrap() {
        Set {
            edit: Edit { to: None, .. },
            reach: Reach::All { own_values },
            ..
        } => own_values,
        set => panic!("{set:?}"),
    };
    assert_eq!(own_values("teamspeak.nickname", "Music"), [bot(2)]);
    assert_eq!(own_values("events.on_connect.nickname", "Music"), [bot(3)]);
    assert_eq!(own_values("events.on_song_start.message", "Now"), []);
    assert_eq!(own_values("audio.bitrate", "64"), []);
}

#[test]
fn a_key_set_for_all_bots_keeps_the_value_of_the_bot_that_asked() {
    let (_dir, location) = setup(
        "[fleet]\nbots = 2\n",
        &[(2, "[teamspeak]\nnickname = \"Second\"\n")],
    );
    let set = location
        .for_bot(bot(2))
        .set("teamspeak.nickname", "Music", true)
        .unwrap();
    assert_eq!(set.edit.to, None);
    assert_eq!(set.config.teamspeak.nickname, "Second");
    assert_eq!(
        set.reach,
        Reach::All {
            own_values: vec![bot(2)]
        }
    );
}

#[test]
fn a_set_is_checked_with_the_file_of_the_bot() {
    let (_dir, location) = setup("", &[(1, "[audio]\ndefault_volume = 80\n")]);
    let err = location
        .for_bot(bot(1))
        .set("audio.max_volume", "50", true)
        .unwrap_err();
    assert!(err.to_string().contains("bot1.toml"), "{err}");
}

#[test]
fn a_set_of_the_config_file_is_checked_with_the_file_of_every_bot() {
    let (_dir, location) = setup(
        "[fleet]\nbots = 2\n",
        &[(2, "[audio]\ndefault_volume = 80\n")],
    );
    let err = location
        .for_bot(bot(1))
        .set("audio.max_volume", "50", true)
        .unwrap_err();
    assert!(err.to_string().contains("bot2.toml"), "{err}");
}

#[test]
fn a_larger_fleet_is_checked_with_the_files_of_its_new_bots() {
    let (_dir, location) = setup("[fleet]\nbots = 2\n", &[(3, "[audio]\nbitrate = 64\n")]);
    let err = location
        .for_bot(bot(1))
        .set("fleet.bots", "3", false)
        .unwrap_err();
    assert!(err.to_string().contains("bot3.toml"), "{err}");
}

#[test]
fn a_file_of_a_bot_that_cannot_be_read_is_an_error() {
    let (_dir, location) = setup("[fleet]\nbots = 2\n", &[]);
    fs::create_dir_all(location.bot_file(bot(2))).unwrap();
    let err = location.for_bot(bot(2)).load().unwrap_err();
    assert!(
        matches!(&err, ConfigError::Read { path, .. } if *path == location.bot_file(bot(2))),
        "{err:?}"
    );
    assert!(
        location
            .for_bot(bot(2))
            .set("teamspeak.nickname", "Second", false)
            .is_err()
    );
    assert!(
        location
            .for_bot(bot(1))
            .set("teamspeak.nickname", "Music", true)
            .is_err()
    );
}

#[test]
fn a_set_in_a_broken_file_of_a_bot_names_the_file() {
    let (_dir, location) = setup("", &[(1, "[teamspeak\n")]);
    let err = location
        .for_bot(bot(1))
        .set("teamspeak.nickname", "First", false)
        .unwrap_err();
    assert!(err.to_string().contains("bot1.toml"), "{err}");
}

#[test]
fn a_set_mends_a_config_file_that_does_not_load() {
    let (_dir, location) = setup("[teamspeak]\nnickname = \"ab\"\n", &[]);
    let set = location
        .for_bot(bot(1))
        .set("teamspeak.nickname", "Music", false)
        .unwrap();
    assert_eq!(set.edit.to, None);
    assert_eq!(set.config.teamspeak.nickname, "Music");
}
