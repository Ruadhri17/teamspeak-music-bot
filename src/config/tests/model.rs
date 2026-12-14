use std::{num::NonZeroUsize, time::Duration};

use crate::config::{location::TEMPLATE, *};

fn parse(toml: &str) -> Result<Config, toml::de::Error> {
    toml::from_str(toml)
}

#[test]
fn template_matches_default() {
    let parsed = parse(TEMPLATE).expect("template must parse");
    assert_eq!(parsed, Config::default());
}

#[test]
fn empty_file_gives_defaults() {
    assert_eq!(parse("").unwrap(), Config::default());
}

#[test]
fn missing_fields_keep_defaults() {
    let config = parse("[audio]\nbitrate = 128\n").unwrap();
    let mut expected = Config::default();
    expected.audio.bitrate = Bitrate::new(128).unwrap();
    assert_eq!(config, expected);
}

#[test]
fn default_survives_toml_round_trip() {
    let written = toml::to_string(&Config::default()).unwrap();
    assert_eq!(parse(&written).unwrap(), Config::default());
}

#[test]
fn unknown_keys_are_rejected_in_every_section() {
    let sections = [
        "teamspeak",
        "audio",
        "events",
        "events.on_connect",
        "events.on_disconnect",
        "events.on_idle",
        "events.on_alone",
        "events.on_party",
        "events.on_song_start",
        "queue",
        "permissions",
        "sources",
        "sources.youtube",
        "sources.local",
        "paths",
        "logging",
    ];
    for section in sections {
        let toml = format!("[{section}]\nunknown_key = 1\n");
        assert!(parse(&toml).is_err(), "[{section}] accepted an unknown key");
    }
    assert!(
        parse("unknown_key = 1\n").is_err(),
        "top level accepted an unknown key"
    );
}

#[test]
fn channel_ref_accepts_id_and_name() {
    let config = parse("[teamspeak]\nhome_channel = 22\n").unwrap();
    assert_eq!(config.teamspeak.home_channel, Some(ChannelRef::Id(22)));

    let config = parse("[teamspeak]\nhome_channel = \"Music/Rock\"\n").unwrap();
    assert_eq!(
        config.teamspeak.home_channel,
        Some(ChannelRef::Name("Music/Rock".into()))
    );
}

#[test]
fn channel_ref_rejects_other_types() {
    assert!(parse("[teamspeak]\nhome_channel = true\n").is_err());
    assert!(parse("[teamspeak]\nhome_channel = -1\n").is_err());
}

#[test]
fn group_ref_accepts_ids_and_names_in_one_list() {
    let config = parse("[permissions]\nadmin_groups = [6, \"Admin\"]\n").unwrap();
    assert_eq!(
        config.permissions.admin_groups,
        [GroupRef::Id(6), GroupRef::Name("Admin".into())]
    );
}

#[test]
fn permission_groups_are_empty_by_default() {
    let config = parse("").unwrap();
    assert!(config.permissions.admin_groups.is_empty());
    assert!(config.permissions.blocked_groups.is_empty());
}

#[test]
fn enums_use_lowercase_names() {
    let config =
        parse("[sources]\ndefault = \"soundcloud\"\n\n[logging]\nlevel = \"trace\"\n").unwrap();
    assert_eq!(config.sources.default, SourceKind::Soundcloud);
    assert_eq!(config.logging.level, LogLevel::Trace);
}

#[test]
fn enums_reject_unknown_names() {
    assert!(
        parse("[sources]\ndefault = \"YouTube\"\n").is_err(),
        "case matters"
    );
    assert!(parse("[sources]\ndefault = \"deezer\"\n").is_err());
    assert!(parse("[logging]\nlevel = \"verbose\"\n").is_err());
}

#[test]
fn durations_use_human_format() {
    let config =
        parse("[audio]\nstart_buffer = \"1s 500ms\"\npause_release_after = \"1h\"\n").unwrap();
    assert_eq!(config.audio.start_buffer, Duration::from_millis(1500));
    assert_eq!(config.audio.pause_release_after, Duration::from_secs(3600));
}

#[test]
fn durations_reject_plain_numbers_and_bad_units() {
    assert!(
        parse("[audio]\nstart_buffer = 3\n").is_err(),
        "unit is required"
    );
    assert!(parse("[audio]\nstart_buffer = \"3 parsecs\"\n").is_err());
}

#[test]
fn queue_max_len_is_optional() {
    assert_eq!(parse("").unwrap().queue.max_len, None);
    let config = parse("[queue]\nmax_len = 100\n").unwrap();
    assert_eq!(config.queue.max_len, NonZeroUsize::new(100));
}

#[test]
fn queue_sizes_reject_zero() {
    assert!(parse("[queue]\nmax_len = 0\n").is_err());
    assert!(parse("[queue]\nshow_page_size = 0\n").is_err());
}

#[test]
fn max_playlist_len_defaults_to_500() {
    assert_eq!(
        parse("").unwrap().sources.max_playlist_len,
        NonZeroUsize::new(500).unwrap()
    );
    let config = parse("[sources]\nmax_playlist_len = 50\n").unwrap();
    assert_eq!(
        config.sources.max_playlist_len,
        NonZeroUsize::new(50).unwrap()
    );
    assert!(parse("[sources]\nmax_playlist_len = 0\n").is_err());
}

#[test]
fn move_to_takes_home_or_a_channel() {
    let config = parse(
        "[events.on_idle]\ndelay = \"5m\"\nmove_to = \"home\"\n\
         [events.on_alone]\ndelay = \"1m\"\nmove_to = { channel = 22 }\n\
         [events.on_party]\ndelay = \"0s\"\nmove_to = { channel = \"Music/Rock\" }\n",
    )
    .unwrap();
    assert_eq!(config.events.on_idle.move_to, Some(Destination::Home));
    assert_eq!(
        config.events.on_alone.move_to,
        Some(Destination::Channel(ChannelRef::Id(22)))
    );
    assert_eq!(
        config.events.on_party.move_to,
        Some(Destination::Channel(ChannelRef::Name("Music/Rock".into())))
    );
}

#[test]
fn move_to_rejects_other_values() {
    for value in ["\"away\"", "22", "{ room = 22 }", "true"] {
        let toml = format!("[events.on_idle]\ndelay = \"5m\"\nmove_to = {value}\n");
        assert!(parse(&toml).is_err(), "{value}");
    }
}

#[test]
fn written_event_has_only_its_actions() {
    let config = parse("[events.on_idle]\ndelay = \"5m\"\n").unwrap();
    assert_eq!(
        config.events.on_idle,
        Event {
            delay: Duration::from_secs(300),
            ..Event::default()
        }
    );
}

#[test]
fn missing_events_go_home() {
    let config = parse("").unwrap();
    assert_eq!(config.events.on_idle.move_to, Some(Destination::Home));
    assert_eq!(config.events.on_alone.move_to, Some(Destination::Home));
    assert_eq!(config.events.on_party.move_to, None);
}

fn party_sound(value: &str) -> Option<Sound> {
    let toml = format!("[events.on_party]\nsound = {value:?}\n");
    parse(&toml).unwrap().events.on_party.sound
}

#[test]
fn sound_takes_a_file_or_a_link() {
    let cases = [
        ("goodbye.wav", Sound::File("goodbye.wav".into())),
        (
            "sounds/my goodbye.wav",
            Sound::File("sounds/my goodbye.wav".into()),
        ),
        (
            "/srv/sounds/bye.ogg",
            Sound::File("/srv/sounds/bye.ogg".into()),
        ),
        (" goodbye.wav ", Sound::File("goodbye.wav".into())),
        (
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            Sound::Link(
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
                    .parse()
                    .unwrap(),
            ),
        ),
        (
            "youtu.be/dQw4w9WgXcQ",
            Sound::Link("https://youtu.be/dQw4w9WgXcQ".parse().unwrap()),
        ),
    ];
    for (value, sound) in cases {
        assert_eq!(party_sound(value), Some(sound), "{value}");
    }
}

#[test]
fn sound_is_written_back_as_one_string() {
    for value in ["goodbye.wav", "https://youtu.be/dQw4w9WgXcQ"] {
        let mut config = Config::default();
        config.events.on_party.sound = party_sound(value);
        let written = toml::to_string(&config).unwrap();
        assert_eq!(parse(&written).unwrap(), config, "{value}");
    }
}

#[test]
fn event_texts_keep_their_placeholders() {
    let config = parse("[events.on_song_start]\nmessage = \"Now playing: {song}\"\n").unwrap();
    let message = config.events.on_song_start.message.unwrap();
    assert_eq!(message.as_str(), "Now playing: {song}");
}

#[test]
fn unknown_placeholder_is_a_config_error() {
    let err = parse("[events.on_song_start]\nmessage = \"Now playing: {title}\"\n").unwrap_err();
    assert!(
        err.to_string().contains("unknown placeholder {title}"),
        "{err}"
    );
}

fn event_volume(value: &str) -> Result<Option<EventVolume>, toml::de::Error> {
    parse(&format!("[events.on_party]\nset_volume = {value}\n"))
        .map(|config| config.events.on_party.set_volume)
}

#[test]
fn set_volume_takes_a_number_or_the_default() {
    assert_eq!(
        event_volume("30").unwrap(),
        Some(EventVolume::Set(Volume::new(30).unwrap()))
    );
    assert_eq!(
        event_volume("0").unwrap(),
        Some(EventVolume::Set(Volume::new(0).unwrap()))
    );
    assert_eq!(
        event_volume(r#""{default}""#).unwrap(),
        Some(EventVolume::Default)
    );
    assert_eq!(parse("").unwrap().events.on_party.set_volume, None);
}

#[test]
fn set_volume_rejects_other_values() {
    for value in [
        "101",
        "300",
        "-1",
        r#""loud""#,
        r#""50""#,
        r#""{song}""#,
        "50.5",
    ] {
        let err = event_volume(value).unwrap_err().to_string();
        assert!(err.contains("set_volume"), "{value}: {err}");
    }
    let err = event_volume("101").unwrap_err().to_string();
    assert!(err.contains(r#"must be 0-100 or "{default}""#), "{err}");
}

#[test]
fn the_avatar_of_an_event_is_only_the_song() {
    let config = parse("[events.on_song_start]\navatar = \"song\"").unwrap();
    assert_eq!(config.events.on_song_start.avatar, Some(EventAvatar::Song));
    assert_eq!(parse(&toml::to_string(&config).unwrap()).unwrap(), config);
    let err = parse("[events.on_song_start]\navatar = \"cover.png\"")
        .unwrap_err()
        .to_string();
    assert!(err.contains("expected `song`"), "{err}");
}

#[test]
fn set_volume_survives_toml_round_trip() {
    let mut config = Config::default();
    config.events.on_idle.set_volume = Some(EventVolume::Default);
    config.events.on_party.set_volume = Some(EventVolume::Set(Volume::new(80).unwrap()));
    let written = toml::to_string(&config).unwrap();
    assert_eq!(parse(&written).unwrap(), config);
}
