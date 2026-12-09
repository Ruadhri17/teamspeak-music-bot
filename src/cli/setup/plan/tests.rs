use std::path::Path;

use secrecy::{ExposeSecret, SecretString};

use crate::{
    cli::setup::plan::*,
    config::{ChannelRef, Config, ConfigLocation, TEMPLATE},
    secrets::{Secret, Secrets},
};

#[test]
fn first_package_manager_found_is_used() {
    assert_eq!(
        PackageManager::detect(|program| program == "dnf"),
        Some(PackageManager::Dnf)
    );
    assert_eq!(
        PackageManager::detect(|program| program == "apt-get" || program == "dnf"),
        Some(PackageManager::Apt)
    );
    assert_eq!(PackageManager::detect(|_| false), None);
}

#[test]
fn apt_refreshes_its_lists_before_installing() {
    assert_eq!(
        PackageManager::Apt.install_commands(&[Package::Ffmpeg, Package::Python]),
        [
            vec!["apt-get", "update", "-q"],
            vec!["apt-get", "install", "-y", "-q", "ffmpeg", "python3"],
        ]
    );
}

#[test]
fn package_names_follow_the_distribution() {
    assert_eq!(
        PackageManager::Dnf.install_commands(&[Package::Ffmpeg]),
        [vec!["dnf", "install", "-y", "ffmpeg-free"]]
    );
    assert_eq!(
        PackageManager::Pacman.install_commands(&[Package::Python, Package::Curl]),
        [vec![
            "pacman",
            "-S",
            "--needed",
            "--noconfirm",
            "python",
            "curl"
        ]]
    );
}

#[test]
fn packages_are_listed_once_and_only_when_missing() {
    let nothing = |_: &str| false;
    assert_eq!(
        packages(&[Tool::YtDlp, Tool::Deno], nothing),
        [Package::Python, Package::Curl]
    );
    let has_curl = |program: &str| program == "curl";
    assert_eq!(packages(&[Tool::Deno], has_curl), [Package::Python]);
    let everything = |_: &str| true;
    assert_eq!(packages(&[Tool::YtDlp], everything), []);
}

#[test]
fn chosen_ffmpeg_is_installed_even_when_present() {
    assert_eq!(packages(&[Tool::Ffmpeg], |_| true), [Package::Ffmpeg]);
}

#[test]
fn missing_tools_are_preselected() {
    let installed = [
        (Tool::Ffmpeg, Some("7.1".to_owned())),
        (Tool::YtDlp, None),
        (Tool::Deno, None),
    ];
    assert_eq!(preselected(&installed, false), [Tool::YtDlp, Tool::Deno]);
    assert_eq!(preselected(&installed, true), Tool::ALL);
}

#[test]
fn deno_has_builds_for_two_architectures() {
    let download = Tool::Deno.download("x86_64").unwrap();
    assert_eq!(download.file, "deno-x86_64-unknown-linux-gnu.zip");
    assert!(download.zipped);
    assert_eq!(
        download.sums_url,
        "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-unknown-linux-gnu.zip.sha256sum"
    );
    assert!(Tool::Deno.download("aarch64").is_some());
    assert!(Tool::Deno.download("riscv64").is_none());
    assert!(Tool::Ffmpeg.download("x86_64").is_none());
}

#[test]
fn yt_dlp_is_the_zipapp() {
    let download = Tool::YtDlp.download("aarch64").unwrap();
    assert_eq!(download.file, "yt-dlp");
    assert!(download.url.ends_with("/releases/latest/download/yt-dlp"));
}

#[test]
fn hash_is_found_by_the_exact_file_name() {
    let sums = "aaa  yt-dlp\nbbb  yt-dlp.exe\nccc *yt-dlp_linux\n";
    assert_eq!(expected_hash(sums, "yt-dlp"), Some("aaa"));
    assert_eq!(expected_hash(sums, "yt-dlp_linux"), Some("ccc"));
    assert_eq!(expected_hash(sums, "yt-dlp.tar.gz"), None);
    assert_eq!(expected_hash("", "yt-dlp"), None);
}

#[test]
fn config_keeps_the_state_in_var_lib() {
    let text = config_file(TEMPLATE, None);
    let config: Config = toml::from_str(&text).unwrap();
    assert_eq!(config.paths.state_dir, std::path::Path::new(STATE_DIR));
    assert_eq!(
        config.paths.secrets_file,
        std::path::Path::new("secrets.toml")
    );
}

fn server(home_channel: Option<&str>) -> Server {
    Server {
        address: "ts.example.com:9988".to_owned(),
        nickname: "DJ \"Quote\" \\ Bot".to_owned(),
        home_channel: home_channel.map(str::to_owned),
    }
}

fn load(text: &str) -> Config {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    ConfigLocation::new(path).unwrap().load().unwrap()
}

#[test]
fn the_answers_go_into_the_config() {
    let config = load(&config_file(TEMPLATE, Some(&server(Some("Music/Lounge")))));
    assert_eq!(config.teamspeak.address, "ts.example.com:9988");
    assert_eq!(config.teamspeak.nickname, "DJ \"Quote\" \\ Bot");
    assert_eq!(
        config.teamspeak.home_channel,
        Some(ChannelRef::Name("Music/Lounge".to_owned()))
    );
    assert_eq!(config.paths.state_dir, std::path::Path::new(STATE_DIR));
}

#[test]
fn answers_that_look_like_the_template_change_only_their_own_line() {
    let server = Server {
        address: "x # home_channel = 22".to_owned(),
        nickname: "nickname = \"MusicBot\"".to_owned(),
        home_channel: Some("5".to_owned()),
    };
    let config = load(&config_file(TEMPLATE, Some(&server)));
    assert_eq!(config.teamspeak.address, "x # home_channel = 22");
    assert_eq!(config.teamspeak.nickname, "nickname = \"MusicBot\"");
    assert_eq!(config.teamspeak.home_channel, Some(ChannelRef::Id(5)));
    let passwords = Passwords {
        server: Some(SecretString::from("# channel_password = \"\"")),
        channel: Some(SecretString::from("lobby")),
    };
    let text = secrets_file(SECRETS_TEMPLATE, &passwords);
    let secrets = Secrets::parse(&text, Path::new(SECRETS_FILE)).unwrap();
    let password = |secret: Option<Secret>| secret.unwrap().expose_secret().to_owned();
    assert_eq!(
        password(secrets.teamspeak.server_password),
        "# channel_password = \"\""
    );
    assert_eq!(password(secrets.teamspeak.channel_password), "lobby");
}

#[test]
fn a_home_channel_of_digits_is_an_id() {
    let config = load(&config_file(TEMPLATE, Some(&server(Some("22")))));
    assert_eq!(config.teamspeak.home_channel, Some(ChannelRef::Id(22)));
}

#[test]
fn without_a_home_channel_the_line_stays_a_comment() {
    let text = config_file(TEMPLATE, Some(&server(None)));
    assert!(text.contains("\n# home_channel = 22"));
    assert_eq!(load(&text).teamspeak.home_channel, None);
}

#[test]
fn the_passwords_go_into_the_secrets() {
    let passwords = Passwords {
        server: Some(SecretString::from("p\"a\\ss")),
        channel: Some(SecretString::from("lobby")),
    };
    let text = secrets_file(SECRETS_TEMPLATE, &passwords);
    let secrets = Secrets::parse(&text, Path::new(SECRETS_FILE)).unwrap();
    let password = |secret: Option<Secret>| secret.unwrap().expose_secret().to_owned();
    assert_eq!(password(secrets.teamspeak.server_password), "p\"a\\ss");
    assert_eq!(password(secrets.teamspeak.channel_password), "lobby");
}

#[test]
fn without_passwords_the_secrets_are_the_template() {
    assert_eq!(
        secrets_file(SECRETS_TEMPLATE, &Passwords::default()),
        SECRETS_TEMPLATE
    );
    let passwords = Passwords {
        server: Some(SecretString::from("x")),
        channel: None,
    };
    let secrets = Secrets::parse(
        &secrets_file(SECRETS_TEMPLATE, &passwords),
        Path::new(SECRETS_FILE),
    )
    .unwrap();
    assert!(secrets.teamspeak.channel_password.is_none());
}

#[test]
fn unit_runs_the_bot_as_its_own_user() {
    let unit = unit_file();
    assert!(unit.contains("\nUser=tsmusic\n"));
    assert!(
        unit.contains("\nExecStart=/usr/local/bin/tsmusic --config /etc/tsmusic/config.toml run\n")
    );
    assert!(unit.contains("\nExecReload=/bin/kill -HUP $MAINPID\n"));
    assert!(unit.contains("\nEnvironment=MALLOC_ARENA_MAX=2\n"));
    assert!(unit.contains("\nRestart=on-failure\n"));
    assert!(unit.contains("\nStateDirectory=tsmusic\n"));
    assert!(unit.contains("\nReadWritePaths=/etc/tsmusic\n"));
    assert!(unit.contains("\nWantedBy=multi-user.target\n"));
}

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

#[test]
fn versions_compare_by_their_numbers() {
    assert!(version("0.2.0") < version("0.3.0"));
    assert!(version("0.9.0") < version("0.10.0"));
    assert!(version("1.0.0") > version("0.99.99"));
    assert_eq!(version("0.2.0"), version("0.2.0"));
}

#[test]
fn a_pre_release_comes_before_its_release() {
    assert!(version("0.3.0-rc.1") < version("0.3.0"));
    assert!(version("0.3.0-rc.1") < version("0.3.0-rc.2"));
    assert!(version("0.3.0-rc.1") > version("0.2.9"));
}

#[test]
fn pre_releases_compare_part_by_part() {
    assert!(version("0.4.1-main.9") < version("0.4.1-main.10"));
    assert!(version("0.4.1-rc.2") < version("0.4.1-rc.10"));
    assert!(version("0.4.1-1") < version("0.4.1-rc"));
    assert!(version("0.4.1-rc") < version("0.4.1-rc.1"));
}

#[test]
fn a_build_of_main_sits_between_two_releases() {
    assert!(version("0.4.0") < version("0.4.1-main.214+g1a2b3c4"));
    assert!(version("0.4.1-main.214+g1a2b3c4") < version("0.4.1"));
    assert!(version("0.4.1-main.214+g1a2b3c4") < version("0.5.0"));
    assert!(version("0.4.1-main.214+g1a2b3c4").is_main_build());
    assert!(!version("0.4.1-rc.1").is_main_build());
    assert!(!version("0.4.1").is_main_build());
}

#[test]
fn build_metadata_does_not_count() {
    assert_eq!(
        version("0.4.1-main.214+g1a2b3c4"),
        version("0.4.1-main.214")
    );
    assert_eq!(version("0.4.0+build.5"), version("0.4.0"));
}

#[test]
fn only_versions_parse() {
    for text in [
        "",
        "0.3",
        "0.3.0.1",
        "v0.3.0",
        "0.3.x",
        "0.3.0-",
        "0..3",
        "0.3.0-rc/1",
        " 0.3.0",
        "0.3.0+",
        "0.3.0+g/1",
        "0.3.0-rc..1",
        "0.3.0-main.1+",
    ] {
        assert_eq!(Version::parse(text), None, "{text:?}");
    }
}

#[test]
fn the_releases_are_on_github() {
    let repo = REPO_URL
        .strip_prefix("https://github.com/")
        .unwrap_or_else(|| panic!("{REPO_URL}"));
    let parts: Vec<&str> = repo.split('/').collect();
    assert!(
        parts.len() == 2 && parts.iter().all(|part| !part.is_empty()) && !repo.ends_with(".git"),
        "{REPO_URL}"
    );
}

#[test]
fn install_sh_downloads_from_the_same_repository() {
    let install = include_str!("../../../../install.sh");
    let repo = REPO_URL.trim_start_matches("https://github.com/");
    assert!(install.contains(&format!("repo=\"{repo}\"")), "{REPO_URL}");
}

#[test]
fn the_tag_comes_from_the_release_page() {
    assert_eq!(
        tag_from_release_url(
            "https://github.com/Ruadhri17/teamspeak-music-bot/releases/tag/v0.2.0\n"
        ),
        Some("v0.2.0")
    );
    assert_eq!(
        tag_from_release_url("https://github.com/Ruadhri17/teamspeak-music-bot/releases"),
        None
    );
    assert_eq!(
        tag_from_release_url("https://github.com/x/y/releases/tag/v0.2.0/../../evil"),
        None
    );
}

#[test]
fn the_version_option_becomes_a_tag() {
    assert_eq!(release_tag("0.3.0").as_deref(), Some("v0.3.0"));
    assert_eq!(release_tag("v0.3.0-rc.1").as_deref(), Some("v0.3.0-rc.1"));
    assert_eq!(release_tag("0.3.0/../../x"), None);
    assert_eq!(release_tag("latest"), None);
    assert_eq!(release_tag("0.4.1-main.214+g1a2b3c4"), None);
}

#[test]
fn the_bot_comes_from_the_release_of_its_tag() {
    let download = bot_download("v0.3.0", "x86_64").unwrap();
    assert_eq!(
        download.url,
        "https://github.com/Ruadhri17/teamspeak-music-bot/releases/download/v0.3.0/tsmusic-x86_64-unknown-linux-gnu"
    );
    assert_eq!(
        download.sums_url,
        "https://github.com/Ruadhri17/teamspeak-music-bot/releases/download/v0.3.0/SHA256SUMS"
    );
    assert_eq!(download.file, "tsmusic-x86_64-unknown-linux-gnu");
    assert_eq!(
        bot_download("v0.3.0", "aarch64").unwrap().file,
        "tsmusic-aarch64-unknown-linux-gnu"
    );
    assert_eq!(bot_download("v0.3.0", "riscv64"), None);
}

#[test]
fn the_build_of_main_has_its_own_release() {
    assert_eq!(
        main_build_version_url(),
        "https://github.com/Ruadhri17/teamspeak-music-bot/releases/download/main-build/VERSION"
    );
    assert_eq!(
        bot_download(MAIN_BUILD_TAG, "aarch64").unwrap().sums_url,
        "https://github.com/Ruadhri17/teamspeak-music-bot/releases/download/main-build/SHA256SUMS"
    );
}

#[test]
fn update_installs_only_what_is_newer_unless_told() {
    let release = version("0.4.0");
    let main = version("0.4.1-main.214+g1a2b3c4");
    let next = version("0.4.1");
    assert_eq!(
        update_action(&release, &main, false, false),
        UpdateAction::Install
    );
    assert_eq!(
        update_action(&main, &next, false, false),
        UpdateAction::Install
    );
    assert_eq!(
        update_action(&main, &main, false, false),
        UpdateAction::UpToDate
    );
    assert_eq!(
        update_action(&main, &release, false, false),
        UpdateAction::RunningIsNewer
    );
    assert_eq!(
        update_action(&main, &release, true, false),
        UpdateAction::Install
    );
    assert_eq!(
        update_action(&main, &release, false, true),
        UpdateAction::Install
    );
    assert_eq!(
        update_action(&main, &main, false, true),
        UpdateAction::Install
    );
}

#[test]
fn a_candidate_is_parsed_once_from_its_tag() {
    let release = Candidate::release("v0.4.0".to_owned()).unwrap();
    assert_eq!(release.version, version("0.4.0"));
    assert!(!release.is_main_build());
    assert!(Candidate::release("0.4.0".to_owned()).is_none());
    assert!(Candidate::release("vnext".to_owned()).is_none());
    let main = Candidate::main_build(version("0.4.1-main.214+g1a2b3c4"));
    assert_eq!(main.tag, "main-build");
    assert!(main.is_main_build());
    assert_eq!(main.version.to_string(), "0.4.1-main.214+g1a2b3c4");
}
