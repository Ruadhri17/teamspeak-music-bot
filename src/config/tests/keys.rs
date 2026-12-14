use secrecy::SecretString;

use crate::{
    config::{
        Config, GroupRef, Trigger,
        keys::{Apply, Change, KEYS, Lookup, Scope, find, get, is_section, list, reload},
        location::TEMPLATE,
    },
    secrets::{Proxy, Secret},
};

const FULL: &str = r#"
[teamspeak]
address = "ts.example:9987"
nickname = "Bot"
description = "Music"
identity_file = "identity.toml"
home_channel = "Lobby/Music"

[audio]
bitrate = 128
complexity = 8
start_buffer = "2s"
max_buffer = "30s"
default_volume = 40
max_volume = 90
pause_release_after = "10m"

[events.on_connect]
delay = "1s"
set_volume = 50
message = "Hello"
sound = "hi.wav"
move_to = "home"
description = "On"
nickname = "{default}"

[events.on_disconnect]
message = "Bye"

[events.on_idle]
delay = "5m"
move_to = { channel = 22 }

[events.on_alone]
delay = "1m"

[events.on_party]
sound = "https://www.youtube.com/watch?v=5NV6Rdv1a3I"

[events.on_song_start]
message = "Now: {song}"

[queue]
max_len = 100
show_page_size = 10

[permissions]
admin_groups = ["Admin", 6]
blocked_groups = ["No Bot"]

[sources]
default = "local"
max_playlist_len = 50
max_parallel_lookups = 3

[sources.youtube]
player_clients = []
cookies_file = "/etc/tsmusic/youtube-cookies.txt"

[sources.local]
music_dir = "/srv/music"

[paths]
state_dir = "/var/lib/tsmusic"
secrets_file = "/etc/tsmusic/secrets.toml"
ffmpeg_path = "/usr/bin/ffmpeg"
yt_dlp_path = "/usr/local/bin/yt-dlp"

[logging]
level = "debug"
metrics_interval = "30s"

[fleet]
bots = 3
ready = 2
leave_after = "10m"
"#;

fn full() -> Config {
    toml::from_str(FULL).unwrap()
}

fn parse(text: &str) -> Config {
    toml::from_str(text).unwrap()
}

fn template_tags() -> Vec<(String, Apply, Scope)> {
    let mut section = String::new();
    let mut tags = Vec::new();
    for line in TEMPLATE.lines() {
        if let Some(name) = line.strip_prefix('[') {
            section = name.split(']').next().unwrap().to_owned();
            continue;
        }
        let line = line.strip_prefix("# ").unwrap_or(line);
        let Some((key, rest)) = line.split_once(" = ") else {
            continue;
        };
        let apply = if rest.contains("# [live]") {
            Apply::Live
        } else if rest.contains("# [restart]") {
            Apply::Restart
        } else if rest.contains("# [unused]") {
            Apply::Unused
        } else {
            continue;
        };
        let scope = if rest.contains("] [bot]") {
            Scope::Bot
        } else {
            Scope::Fleet
        };
        tags.push((format!("{section}.{}", key.trim()), apply, scope));
    }
    tags
}

#[test]
fn every_key_of_the_template_has_its_tag_in_the_table() {
    let tags = template_tags();
    assert!(tags.len() > 30, "{tags:?}");
    for (name, apply, scope) in tags {
        let (key, cut) = find(&name).unwrap_or_else(|| panic!("{name} is not in KEYS"));
        assert_eq!(cut, name);
        assert_eq!(key.apply, apply, "{name}");
        assert_eq!(key.scope, scope, "{name}");
    }
}

#[test]
fn every_key_of_a_full_config_is_in_the_table() {
    let mut names = Vec::new();
    let tree = toml::Table::try_from(full()).unwrap();
    collect(&tree, "", &mut names);
    for name in names {
        assert!(find(&name).is_some(), "{name} is not in KEYS");
    }
}

fn collect(table: &toml::Table, prefix: &str, names: &mut Vec<String>) {
    for (name, value) in table {
        let name = format!("{prefix}{name}");
        match value {
            toml::Value::Table(inner) => collect(inner, &format!("{name}."), names),
            _ => names.push(name),
        }
    }
}

#[test]
fn every_key_of_the_table_is_used() {
    let tags = template_tags();
    for key in KEYS {
        let used = tags
            .iter()
            .any(|(name, ..)| find(name).is_some_and(|(found, _)| found.name == key.name));
        assert!(used, "{} is not in config.example.toml", key.name);
    }
}

#[test]
fn a_part_of_a_value_belongs_to_its_key() {
    let (key, cut) = find("events.on_idle.move_to.channel").unwrap();
    assert_eq!(key.name, "events.*.move_to");
    assert_eq!(cut, "events.on_idle.move_to");
    assert!(find("teamspeak.colour").is_none());
    assert!(find("teamspeak").is_none());
}

#[test]
fn sections_are_the_parents_of_keys() {
    for section in ["teamspeak", "events", "events.on_connect", "events.on_idle"] {
        assert!(is_section(section), "{section}");
    }
    for name in [
        "",
        "teamspeak.nickname",
        "events.on_typo",
        "events.on_idle.move_to",
        "colour",
        "teamspeak.colour",
    ] {
        assert!(!is_section(name), "{name}");
    }
}

#[test]
fn paths_to_files_and_programs_are_changed_only_in_the_file() {
    let file_only: Vec<&str> = KEYS
        .iter()
        .filter(|key| key.change == Change::FileOnly)
        .map(|key| key.name)
        .collect();
    assert_eq!(
        file_only,
        [
            "teamspeak.identity_file",
            "teamspeak.avatar",
            "events.*.sound",
            "sources.youtube.cookies_file",
            "sources.local.music_dir",
            "paths.state_dir",
            "paths.secrets_file",
            "paths.ffmpeg_path",
            "paths.yt_dlp_path",
        ]
    );
}

#[test]
fn only_real_events_have_keys() {
    assert!(find("events.on_party.sound").is_some());
    assert!(find("events.on_disconnect.message").is_some());
    assert!(find("events.on_typo.sound").is_none());
    assert!(find("events.on_disconnect.sound").is_none());
    let config = full();
    assert_eq!(get(&config, "events.on_typo.sound"), Err(Lookup::Unknown));
    assert_eq!(
        get(&config, "events.on_disconnect.sound"),
        Err(Lookup::Unknown)
    );
    assert_eq!(get(&config, "events.on_alone.sound"), Ok(None));
}

#[test]
fn the_events_match_the_model() {
    let tree = toml::Table::try_from(full()).unwrap();
    let mut names: Vec<&str> = tree["events"]
        .as_table()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    let mut expected: Vec<&str> = Trigger::ALL
        .iter()
        .map(|trigger| trigger.name())
        .chain(["on_disconnect"])
        .collect();
    expected.sort_unstable();
    assert_eq!(names, expected);
}

#[test]
fn an_unchanged_file_changes_nothing() {
    let reloaded = reload(&full(), full()).unwrap();
    assert!(reloaded.live.is_empty());
    assert!(reloaded.restart.is_empty());
    assert_eq!(reloaded.config, full());
}

#[test]
fn live_keys_are_taken() {
    let mut new = full();
    new.teamspeak.nickname = "Other".into();
    new.queue.max_len = None;
    let reloaded = reload(&full(), new.clone()).unwrap();
    assert_eq!(reloaded.live, ["queue.max_len", "teamspeak.nickname"]);
    assert!(reloaded.restart.is_empty());
    assert_eq!(reloaded.config, new);
}

#[test]
fn keys_that_need_a_restart_keep_their_running_value() {
    let mut new = full();
    new.teamspeak.address = "other.example".into();
    new.teamspeak.nickname = "Other".into();
    new.sources.max_parallel_lookups = 9.try_into().unwrap();
    let reloaded = reload(&full(), new).unwrap();
    assert_eq!(reloaded.live, ["teamspeak.nickname"]);
    assert_eq!(
        reloaded.restart,
        ["sources.max_parallel_lookups", "teamspeak.address"]
    );
    let mut expected = full();
    expected.teamspeak.nickname = "Other".into();
    assert_eq!(reloaded.config, expected);
}

#[test]
fn a_changed_inline_table_is_one_key() {
    let old = full();
    let new = parse(&FULL.replace("move_to = { channel = 22 }", "move_to = \"home\""));
    let reloaded = reload(&old, new).unwrap();
    assert_eq!(reloaded.live, ["events.on_idle.move_to"]);
}

#[test]
fn get_shows_a_value_as_toml() {
    let config = full();
    assert_eq!(get(&config, "audio.bitrate"), Ok(Some("128".into())));
    assert_eq!(
        get(&config, "permissions.admin_groups"),
        Ok(Some(r#"["Admin", 6]"#.into()))
    );
    assert_eq!(
        get(&config, "events.on_idle.move_to"),
        Ok(Some("{ channel = 22 }".into()))
    );
    assert_eq!(get(&Config::default(), "teamspeak.home_channel"), Ok(None));
    assert_eq!(get(&config, "teamspeak.colour"), Err(Lookup::Unknown));
    assert_eq!(get(&config, "teamspeak"), Err(Lookup::Section));
}

#[test]
fn list_shows_the_keys_and_sections_of_a_section() {
    let config = full();
    let top = list(&config, "").unwrap();
    assert!(top.contains(&"[teamspeak]".to_owned()), "{top:?}");
    assert!(top.contains(&"[events]".to_owned()), "{top:?}");
    let sources = list(&config, "sources").unwrap();
    assert!(
        sources.contains(&"default = \"local\"".to_owned()),
        "{sources:?}"
    );
    assert!(
        sources.contains(&"[sources.youtube]".to_owned()),
        "{sources:?}"
    );
    let idle = list(&config, "events.on_idle").unwrap();
    assert!(
        idle.contains(&"move_to = { channel = 22 }".to_owned()),
        "{idle:?}"
    );
    assert_eq!(list(&config, "audio.bitrate"), Err(Lookup::Value));
    assert_eq!(list(&config, "nothing"), Err(Lookup::Unknown));
}

fn with_proxy() -> Config {
    let url = SecretString::from("socks5h://127.0.0.1:1080");
    let mut config = full();
    config.sources.youtube.proxy = Some(Proxy::try_from(Secret::try_from(url).unwrap()).unwrap());
    config
}

#[test]
fn the_proxy_of_the_secrets_stays_after_a_reload() {
    let old = with_proxy();
    let mut live_only = full();
    live_only.teamspeak.nickname = "Other".into();
    let reloaded = reload(&old, live_only).unwrap();
    assert_eq!(reloaded.live, ["teamspeak.nickname"]);
    assert_eq!(
        reloaded.config.sources.youtube.proxy,
        old.sources.youtube.proxy
    );

    let mut with_restart = full();
    with_restart.teamspeak.address = "other.example".into();
    let reloaded = reload(&old, with_restart).unwrap();
    assert_eq!(reloaded.restart, ["teamspeak.address"]);
    assert_eq!(
        reloaded.config.sources.youtube.proxy,
        old.sources.youtube.proxy
    );

    let reloaded = reload(&old, full()).unwrap();
    assert!(reloaded.live.is_empty() && reloaded.restart.is_empty());
    assert_eq!(
        reloaded.config.sources.youtube.proxy,
        old.sources.youtube.proxy
    );
}

#[test]
fn a_restart_key_keeps_its_value_at_any_depth() {
    let mut new = full();
    new.paths.state_dir = "/elsewhere".into();
    new.audio.max_buffer = std::time::Duration::from_secs(20);
    let reloaded = reload(&full(), new).unwrap();
    assert_eq!(reloaded.restart, ["audio.max_buffer", "paths.state_dir"]);
    assert_eq!(reloaded.config, full());
}

#[test]
fn the_keys_of_a_bot_are_its_name_its_sound_and_its_rules() {
    let per_bot: Vec<&str> = KEYS
        .iter()
        .filter(|key| key.scope == Scope::Bot)
        .map(|key| key.name)
        .collect();
    assert_eq!(
        per_bot,
        [
            "teamspeak.nickname",
            "teamspeak.description",
            "teamspeak.home_channel",
            "teamspeak.avatar",
            "audio.default_volume",
            "audio.max_volume",
            "events.on_disconnect.message",
            "events.*.delay",
            "events.*.set_volume",
            "events.*.message",
            "events.*.avatar",
            "events.*.sound",
            "events.*.move_to",
            "events.*.description",
            "events.*.nickname",
            "queue.max_len",
            "queue.show_page_size",
            "permissions.admin_groups",
            "permissions.blocked_groups",
            "sources.default",
        ]
    );
}

#[test]
fn new_admins_of_the_config_file_are_taken_at_once() {
    let old = full();
    let mut new = full();
    new.permissions.fleet_admin_groups = vec![GroupRef::Id(42)];
    let reloaded = reload(&old, new).unwrap();
    assert_eq!(reloaded.live, ["permissions.admin_groups"]);
    assert_eq!(
        reloaded.config.permissions.fleet_admin_groups,
        [GroupRef::Id(42)]
    );
}
