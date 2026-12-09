use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use tempfile::TempDir;

use crate::{
    config::{
        Config, ConfigError, Sound,
        location::{ConfigLocation, SetError, TEMPLATE},
    },
    secrets::file::FileError,
};

fn setup() -> (TempDir, ConfigLocation) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let location = ConfigLocation::new(dir.path().join("config.toml")).expect("valid path");
    (dir, location)
}

fn setup_with(content: &str) -> (TempDir, ConfigLocation) {
    let (dir, location) = setup();
    fs::write(location.file_path(), content).expect("write config");
    (dir, location)
}

fn read(location: &ConfigLocation) -> String {
    fs::read_to_string(location.file_path()).expect("read config")
}

fn cause(err: &ConfigError) -> String {
    std::error::Error::source(err)
        .map(ToString::to_string)
        .unwrap_or_default()
}

fn resolved_default(dir: &Path) -> Config {
    let mut config = Config::default();
    config.paths.state_dir = dir.join("state");
    config.paths.secrets_file = dir.join("secrets.toml");
    config
}

#[test]
fn new_makes_relative_path_absolute() {
    let location = ConfigLocation::new("config.toml".into()).unwrap();
    let expected = std::env::current_dir().unwrap().join("config.toml");
    assert_eq!(location.file_path(), expected);
}

#[test]
fn new_keeps_absolute_path() {
    let location = ConfigLocation::new("/etc/tsmusic/config.toml".into()).unwrap();
    assert_eq!(location.file_path(), Path::new("/etc/tsmusic/config.toml"));
}

#[test]
fn new_rejects_root() {
    let err = ConfigLocation::new("/".into()).unwrap_err();
    assert!(
        matches!(&err, ConfigError::InvalidPath { path, .. } if path == Path::new("/")),
        "{err:?}"
    );
}

#[test]
fn new_rejects_empty_path() {
    let err = ConfigLocation::new(PathBuf::new()).unwrap_err();
    assert!(matches!(err, ConfigError::InvalidPath { .. }), "{err:?}");
}

#[test]
fn init_writes_template() {
    let (_dir, location) = setup();
    location.init(false).unwrap();
    assert_eq!(read(&location), TEMPLATE);
}

#[test]
fn init_refuses_to_overwrite_existing_file() {
    let (_dir, location) = setup_with("# my config");
    let err = location.init(false).unwrap_err();
    assert!(matches!(err, ConfigError::AlreadyExists { .. }), "{err:?}");
    assert_eq!(
        read(&location),
        "# my config",
        "existing file must not change"
    );
}

#[test]
fn init_force_overwrites_existing_file() {
    let (_dir, location) = setup_with("# my config");
    location.init(true).unwrap();
    assert_eq!(read(&location), TEMPLATE);
}

#[test]
fn init_force_creates_missing_file() {
    let (_dir, location) = setup();
    location.init(true).unwrap();
    assert_eq!(read(&location), TEMPLATE);
}

#[test]
fn init_fails_when_directory_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let location = ConfigLocation::new(dir.path().join("missing/config.toml")).unwrap();
    for force in [false, true] {
        let err = location.init(force).unwrap_err();
        assert!(
            matches!(err, ConfigError::Write { .. }),
            "force = {force}: {err:?}"
        );
    }
}

#[test]
fn load_after_init_gives_defaults() {
    let (dir, location) = setup();
    location.init(false).unwrap();
    assert_eq!(location.load().unwrap(), resolved_default(dir.path()));
}

#[test]
fn load_empty_file_gives_defaults() {
    let (dir, location) = setup_with("");
    assert_eq!(location.load().unwrap(), resolved_default(dir.path()));
}

#[test]
fn load_reads_values_and_keeps_other_defaults() {
    let (_dir, location) =
        setup_with("[teamspeak]\nnickname = \"DJ Bot\"\n\n[audio]\nbitrate = 128\n");
    let config = location.load().unwrap();
    assert_eq!(config.teamspeak.nickname, "DJ Bot");
    assert_eq!(config.audio.bitrate.get(), 128);
    assert_eq!(
        config.teamspeak.address,
        Config::default().teamspeak.address
    );
    assert_eq!(config.audio.complexity, Config::default().audio.complexity);
}

#[test]
fn load_missing_file() {
    let (_dir, location) = setup();
    let err = location.load().unwrap_err();
    assert!(
        matches!(&err, ConfigError::NotFound { path } if path == location.file_path()),
        "{err:?}"
    );
    assert!(
        err.to_string()
            .contains("`sudo tsmusic setup` creates /etc/tsmusic/config.toml"),
        "hint missing: {err}"
    );
}

#[test]
fn load_unreadable_file() {
    let (_dir, location) = setup();
    fs::create_dir(location.file_path()).unwrap();
    let err = location.load().unwrap_err();
    assert!(matches!(err, ConfigError::Read { .. }), "{err:?}");
}

#[test]
fn a_config_without_access_says_how_to_run_the_command() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let (_dir, location) = setup_with("");
    fs::set_permissions(location.file_path(), fs::Permissions::from_mode(0o000)).unwrap();

    let err = location.load().unwrap_err();

    assert!(matches!(err, ConfigError::NoAccess { .. }), "{err:?}");
    assert!(err.to_string().contains("sudo -u tsmusic tsmusic"), "{err}");
}

#[test]
fn load_invalid_toml() {
    let (_dir, location) = setup_with("[teamspeak\n");
    let err = location.load().unwrap_err();
    let ConfigError::Parse { path, .. } = &err else {
        panic!("expected Parse, got {err:?}");
    };
    assert_eq!(path, location.file_path());
}

#[test]
fn load_rejects_unknown_field() {
    let (_dir, location) = setup_with("[teamspeak]\nnick = \"DJ\"\n");
    let err = location.load().unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    assert!(
        cause(&err).contains("unknown field `nick`"),
        "{}",
        cause(&err)
    );
}

#[test]
fn load_rejects_yt_dlp_path_in_its_old_section() {
    let (_dir, location) = setup_with("[sources.youtube]\nyt_dlp_path = \"yt-dlp\"\n");
    let err = location.load().unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
    assert!(
        cause(&err).contains("unknown field `yt_dlp_path`"),
        "{}",
        cause(&err)
    );
}

#[test]
fn load_rejects_unknown_section() {
    let (_dir, location) = setup_with("[teamspek]\naddress = \"localhost\"\n");
    let err = location.load().unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
}

#[test]
fn load_rejects_wrong_type() {
    let (_dir, location) = setup_with("[audio]\nbitrate = \"fast\"\n");
    let err = location.load().unwrap_err();
    assert!(matches!(err, ConfigError::Parse { .. }), "{err:?}");
}

#[test]
fn load_reports_out_of_range_value_with_line() {
    let (_dir, location) = setup_with("[audio]\nbitrate = 500\n");
    let err = location.load().unwrap_err();
    let cause = cause(&err);
    assert!(cause.contains("line 2"), "{cause}");
    assert!(
        cause.contains("bitrate must be between 32 and 192 kb/s"),
        "{cause}"
    );
}

#[test]
fn load_resolves_relative_paths_against_config_dir() {
    let (dir, location) = setup_with(
        r#"
[paths]
state_dir = "data/state"
secrets_file = "private/secrets.toml"

[events.on_idle]
delay = "1m"
sound = "sounds/bye.wav"

[events.on_alone]
delay = "1m"
sound = "alone.wav"

[events.on_party]
sound = "sounds/hi.wav"

[sources.local]
music_dir = "music"

[sources.youtube]
cookies_file = "youtube-cookies.txt"
"#,
    );
    let config = location.load().unwrap();
    let base = dir.path();
    assert_eq!(config.paths.state_dir, base.join("data/state"));
    assert_eq!(config.paths.secrets_file, base.join("private/secrets.toml"));
    assert_eq!(
        config.events.on_idle.sound,
        Some(Sound::File(base.join("sounds/bye.wav")))
    );
    assert_eq!(
        config.events.on_alone.sound,
        Some(Sound::File(base.join("alone.wav")))
    );
    assert_eq!(
        config.events.on_party.sound,
        Some(Sound::File(base.join("sounds/hi.wav")))
    );
    assert_eq!(config.sources.local.music_dir, Some(base.join("music")));
    assert_eq!(
        config.sources.youtube.cookies_file,
        Some(base.join("youtube-cookies.txt"))
    );
}

#[test]
fn load_keeps_absolute_paths() {
    let (_dir, location) = setup_with(
        r#"
[paths]
state_dir = "/var/lib/tsmusic"

[events.on_idle]
delay = "1m"
sound = "/usr/share/tsmusic/bye.wav"

[sources.local]
music_dir = "/srv/music"
"#,
    );
    let config = location.load().unwrap();
    assert_eq!(config.paths.state_dir, Path::new("/var/lib/tsmusic"));
    assert_eq!(
        config.events.on_idle.sound,
        Some(Sound::File("/usr/share/tsmusic/bye.wav".into()))
    );
    assert_eq!(
        config.sources.local.music_dir.as_deref(),
        Some(Path::new("/srv/music"))
    );
}

#[test]
fn load_keeps_missing_optional_paths_empty() {
    let (_dir, location) = setup_with("");
    let config = location.load().unwrap();
    assert_eq!(config.events.on_idle.sound, None);
    assert_eq!(config.events.on_alone.sound, None);
    assert_eq!(config.events.on_party.sound, None);
    assert_eq!(config.sources.local.music_dir, None);
    assert_eq!(config.sources.youtube.cookies_file, None);
}

#[test]
fn load_keeps_bare_program_names() {
    let (_dir, location) =
        setup_with("[paths]\nffmpeg_path = \"ffmpeg\"\nyt_dlp_path = \"yt-dlp\"\n");
    let config = location.load().unwrap();
    assert_eq!(config.paths.ffmpeg_path, Path::new("ffmpeg"));
    assert_eq!(config.paths.yt_dlp_path, Path::new("yt-dlp"));
}

#[test]
fn load_resolves_program_paths_with_directory() {
    let (dir, location) = setup_with(
        "[paths]\nffmpeg_path = \"./bin/ffmpeg\"\nyt_dlp_path = \"/usr/local/bin/yt-dlp\"\n",
    );
    let config = location.load().unwrap();
    assert_eq!(config.paths.ffmpeg_path, dir.path().join("./bin/ffmpeg"));
    assert_eq!(config.paths.yt_dlp_path, Path::new("/usr/local/bin/yt-dlp"));
}

#[test]
fn load_rejects_config_breaking_validation_rule() {
    let (_dir, location) = setup_with("[audio]\ndefault_volume = 80\nmax_volume = 50\n");
    let err = location.load().unwrap_err();
    assert!(
        matches!(&err, ConfigError::Invalid { path, .. } if path == location.file_path()),
        "{err:?}"
    );
    assert!(
        cause(&err).contains("audio.default_volume"),
        "{}",
        cause(&err)
    );
}

#[test]
fn load_keeps_sound_links() {
    let (_dir, location) = setup_with(
        r#"
[events.on_party]
sound = "https://youtu.be/dQw4w9WgXcQ"
"#,
    );
    let config = location.load().unwrap();
    assert_eq!(
        config.events.on_party.sound,
        Some(Sound::Link("https://youtu.be/dQw4w9WgXcQ".parse().unwrap()))
    );
}

#[test]
fn set_changes_one_key_and_keeps_the_rest_of_the_file() {
    let text = "# Note.\n[queue]\nshow_page_size = 15  # mine\n\n[audio]\nbitrate = 64\n";
    let (_dir, location) = setup_with(text);
    let (edited, config) = location.set("queue.show_page_size", "5").unwrap();
    assert_eq!(
        edited,
        "# Note.\n[queue]\nshow_page_size = 5  # mine\n\n[audio]\nbitrate = 64\n"
    );
    assert_eq!(config.queue.show_page_size.get(), 5);
    assert_eq!(config.audio.bitrate.get(), 64);
    assert_eq!(read(&location), text);
}

#[test]
fn set_takes_a_word_as_text() {
    let (_dir, location) = setup_with("");
    let (edited, config) = location.set("teamspeak.nickname", "Music Bot").unwrap();
    assert_eq!(edited, "[teamspeak]\nnickname = \"Music Bot\"\n");
    assert_eq!(config.teamspeak.nickname, "Music Bot");
}

#[test]
fn set_takes_text_when_the_toml_value_does_not_fit() {
    let (_dir, location) = setup_with("");
    let (_, config) = location.set("teamspeak.nickname", "1234").unwrap();
    assert_eq!(config.teamspeak.nickname, "1234");
    let (_, config) = location
        .set("events.on_connect.set_volume", "{default}")
        .unwrap();
    assert_eq!(read(&location), "");
    assert!(config.events.on_connect.set_volume.is_some());
}

#[test]
fn set_changes_a_part_of_a_value() {
    let (_dir, location) =
        setup_with("[events.on_idle]\ndelay = \"5m\"\nmove_to = { channel = 22 }\n");
    let (edited, _) = location
        .set("events.on_idle.move_to.channel", "Lobby")
        .unwrap();
    assert_eq!(
        edited,
        "[events.on_idle]\ndelay = \"5m\"\nmove_to = { channel = \"Lobby\" }\n"
    );
}

#[test]
fn set_refuses_what_is_not_a_key_it_may_change() {
    let (_dir, location) = setup_with("");
    let refused = |key: &str| location.set(key, "1").unwrap_err();
    assert!(matches!(refused("queue.colour"), SetError::Unknown(key) if key == "queue.colour"));
    assert!(matches!(refused("queue"), SetError::Section(key) if key == "queue"));
    assert!(matches!(
        refused("paths.ffmpeg_path"),
        SetError::FileOnly(_)
    ));
    assert!(matches!(
        refused("events.on_connect.sound"),
        SetError::FileOnly(_)
    ));
    assert!(matches!(
        refused("events.on_idle.move_to.a.b"),
        SetError::Unknown(_)
    ));
}

#[test]
fn set_refuses_a_key_inside_a_plain_value() {
    let (_dir, location) = setup_with("[logging]\nlevel = \"info\"\n");
    let err = location.set("logging.level.x", "1").unwrap_err();
    assert_eq!(
        format!("{:#}", anyhow::Error::from(err)),
        "logging.level.x cannot be set: level holds a value, not a section"
    );
}

#[test]
fn set_says_why_a_value_of_the_right_type_is_refused() {
    let (_dir, location) = setup_with("");
    let err = location.set("teamspeak.nickname", "15").unwrap_err();
    let SetError::Config(err) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(err, ConfigError::Invalid { .. }), "{err:?}");
    assert!(
        cause(&err).contains("teamspeak.nickname"),
        "{}",
        cause(&err)
    );
    let err = location.set("audio.bitrate", "500").unwrap_err();
    let SetError::Config(err) = err else {
        panic!("{err:?}");
    };
    assert!(!cause(&err).contains("invalid type"), "{}", cause(&err));
}

#[test]
fn set_refuses_a_value_that_breaks_the_config() {
    let (_dir, location) = setup_with("[queue]\nshow_page_size = 15\n");
    let err = location.set("queue.show_page_size", "0").unwrap_err();
    assert!(
        matches!(err, SetError::Config(ConfigError::Parse { .. })),
        "{err:?}"
    );
    assert_eq!(read(&location), "[queue]\nshow_page_size = 15\n");
}

#[test]
fn set_needs_the_file() {
    let (_dir, location) = setup();
    let err = location.set("queue.show_page_size", "5").unwrap_err();
    assert!(
        matches!(err, SetError::Config(ConfigError::NotFound { .. })),
        "{err:?}"
    );
}

#[test]
fn save_writes_the_file_for_the_group_to_read() {
    let (_dir, location) = setup_with("[queue]\nshow_page_size = 15\n");
    let (edited, _) = location.set("queue.show_page_size", "5").unwrap();
    location.save(&edited).unwrap();
    assert_eq!(read(&location), edited);
    let mode = fs::metadata(location.file_path())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(location.load().unwrap().queue.show_page_size.get(), 5);
}

#[test]
fn save_writes_through_a_symlink_and_keeps_it() {
    let (dir, location) = setup();
    let real = dir.path().join("real.toml");
    fs::write(&real, "[queue]\nshow_page_size = 15\n").unwrap();
    std::os::unix::fs::symlink(&real, location.file_path()).unwrap();
    let (edited, _) = location.set("queue.show_page_size", "5").unwrap();
    location.save(&edited).unwrap();
    let link = fs::symlink_metadata(location.file_path()).unwrap();
    assert!(link.file_type().is_symlink());
    assert_eq!(fs::read_to_string(&real).unwrap(), edited);
}

#[test]
fn save_does_not_replace_a_symlink_it_cannot_follow() {
    let (dir, location) = setup();
    let other = dir.path().join("other.toml");
    std::os::unix::fs::symlink(location.file_path(), &other).unwrap();
    std::os::unix::fs::symlink(&other, location.file_path()).unwrap();
    let err = location.save("[queue]\n").unwrap_err();
    assert!(matches!(err, FileError::Write { .. }), "{err:?}");
    let link = fs::symlink_metadata(location.file_path()).unwrap();
    assert!(link.file_type().is_symlink());
}
