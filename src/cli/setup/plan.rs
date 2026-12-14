//! The decisions of `tsmusic setup` without any I/O: where things go, what each program needs,
//! the commands of each package manager and the files setup writes.

use std::{cmp::Ordering, fmt, num::NonZeroU8};

use secrecy::{ExposeSecret, SecretString};

use crate::{config::MAX_BOTS, secrets::CREDENTIAL_NAME};

/// The bot binary.
pub const BIN: &str = "/usr/local/bin/tsmusic";
/// `yt-dlp` and `deno` from GitHub. Before `/usr/bin` in `PATH`, so it wins over an old
/// copy from the package manager.
pub const TOOLS_DIR: &str = "/usr/local/bin";
/// The programs setup unpacks, each in its own directory. Only root writes here.
pub const LIB_DIR: &str = "/usr/local/lib/tsmusic";
/// What the admin writes: the config and the secrets.
pub const CONFIG_DIR: &str = "/etc/tsmusic";
pub const CONFIG_FILE: &str = crate::config::DEFAULT_FILE;
pub const SECRETS_FILE: &str = "/etc/tsmusic/secrets.toml";
/// Written as `SECRETS_FILE` when there is none.
pub const SECRETS_TEMPLATE: &str = include_str!("../../../secrets.example.toml");
/// What the bot writes itself: the identity. Also its home, for the caches of yt-dlp and deno.
pub const STATE_DIR: &str = "/var/lib/tsmusic";
pub const UNIT_FILE: &str = "/etc/systemd/system/tsmusic.service";
/// The secrets encrypted with `systemd-creds`, which only root and the service read.
pub const SECRETS_CRED: &str = "/etc/tsmusic/secrets.cred";
/// A new `SECRETS_CRED` before it replaces the old one in a single rename.
pub const SECRETS_CRED_NEW: &str = "/etc/tsmusic/secrets.cred.new";
/// Hands `SECRETS_CRED` to the service. Apart from the unit, which setup overwrites.
pub const DROP_IN_DIR: &str = "/etc/systemd/system/tsmusic.service.d";
pub const DROP_IN_FILE: &str = "/etc/systemd/system/tsmusic.service.d/secrets.conf";
/// The first systemd with `systemd-creds` and `LoadCredentialEncrypted`.
pub const MIN_SYSTEMD_CREDS: u32 = 250;
/// The service, the user and the group have the same name.
pub const SERVICE: &str = "tsmusic";

/// A program the bot runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Ffmpeg,
    YtDlp,
    Deno,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Ffmpeg, Tool::YtDlp, Tool::Deno];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::YtDlp => "yt-dlp",
            Tool::Deno => "deno",
        }
    }

    pub fn version_flag(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "-version",
            Tool::YtDlp | Tool::Deno => "--version",
        }
    }

    /// What it is for, shown in the list.
    pub fn purpose(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "decodes every track",
            Tool::YtDlp => "YouTube and SoundCloud",
            Tool::Deno => "runs the JavaScript of YouTube for yt-dlp",
        }
    }

    /// Packages its installation needs. `yt-dlp` is a Python zipapp, setup unpacks and
    /// compiles it, see `Form::Zipapp`. Python also unpacks the zip of `deno`.
    pub fn packages(self) -> &'static [Package] {
        match self {
            Tool::Ffmpeg => &[Package::Ffmpeg],
            Tool::YtDlp | Tool::Deno => &[Package::Python, Package::Curl],
        }
    }

    /// The latest release on GitHub, `None` for a tool from the package manager or an
    /// architecture without a build.
    pub fn download(self, arch: &str) -> Option<Download> {
        match self {
            Tool::Ffmpeg => None,
            Tool::YtDlp => Some(Download {
                url: "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp".into(),
                sums_url: "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS"
                    .into(),
                file: "yt-dlp".into(),
                form: Form::Zipapp,
            }),
            Tool::Deno => {
                let file = format!("deno-{}.zip", deno_target(arch)?);
                let base = "https://github.com/denoland/deno/releases/latest/download";
                Some(Download {
                    url: format!("{base}/{file}"),
                    sums_url: format!("{base}/{file}.sha256sum"),
                    file,
                    form: Form::Zip,
                })
            }
        }
    }
}

/// A file from a GitHub release and the file with its SHA-256 sum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub url: String,
    pub sums_url: String,
    /// The name in the sums file.
    pub file: String,
    pub form: Form,
}

/// What a download is and how setup installs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// The program itself.
    Program,
    /// A zip with the program inside, under the name of the tool.
    Zip,
    /// A Python zipapp. Python compiles the files of a zipapp again at every start, which
    /// for yt-dlp takes longer than its work. So setup unpacks it into `LIB_DIR`, compiles
    /// it once and puts a launcher by its name into `TOOLS_DIR`.
    Zipapp,
}

/// Where setup unpacks the zipapp of `tool`.
pub fn unpacked_dir(tool: Tool) -> String {
    format!("{LIB_DIR}/{}", tool.name())
}

/// The program in `TOOLS_DIR` that starts the zipapp unpacked into `dir`. Python finds the
/// zipapp's modules next to its `__main__.py`, like in the zip.
pub fn launcher(dir: &str) -> String {
    format!("#!/bin/sh\nexec python3 {dir} \"$@\"\n")
}

/// Where the releases of the bot are: `repository` in Cargo.toml, a GitHub URL.
const REPO_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// The tag of the one pre-release CI replaces with every push to main: the newest build of
/// main, never `releases/latest`. Not `main`, a tag named like the branch makes git refs
/// ambiguous.
pub const MAIN_BUILD_TAG: &str = "main-build";

/// The version of the build of main, a file of its release, read before the download.
pub fn main_build_version_url() -> String {
    format!("{REPO_URL}/releases/download/{MAIN_BUILD_TAG}/VERSION")
}

/// Redirects to the page of the latest release, `.../releases/tag/<tag>`.
pub fn latest_release_url() -> String {
    format!("{REPO_URL}/releases/latest")
}

/// The tag at the end of the URL `latest_release_url` redirects to.
pub fn tag_from_release_url(url: &str) -> Option<&str> {
    let (_, tag) = url.trim_end().rsplit_once("/releases/tag/")?;
    is_tag(tag).then_some(tag)
}

/// `--version` as a tag: `0.3.0` and `v0.3.0` both give `v0.3.0`. It goes into a URL, so
/// only a version is accepted.
pub fn release_tag(version: &str) -> Option<String> {
    let tag = format!("v{}", version.strip_prefix('v').unwrap_or(version));
    is_tag(&tag).then_some(tag)
}

/// A release tag, without build metadata: `+` has no place in the URL of a release.
fn is_tag(tag: &str) -> bool {
    !tag.contains('+') && tag.strip_prefix('v').and_then(Version::parse).is_some()
}

/// The binary of the release `tag` for `std::env::consts::ARCH`, with the sums of the release.
pub fn bot_download(tag: &str, arch: &str) -> Option<Download> {
    let file = format!("tsmusic-{}", deno_target(arch)?);
    let base = format!("{REPO_URL}/releases/download/{tag}");
    Some(Download {
        url: format!("{base}/{file}"),
        sums_url: format!("{base}/SHA256SUMS"),
        file,
        form: Form::Program,
    })
}

/// A version of the bot: `0.3.0`, `0.3.0-rc.1`, or a build of main like
/// `0.4.1-main.214+g1a2b3c4`. Compares by semver precedence: a pre-release comes before
/// its release, its parts compare number by number (`main.9` before `main.10`), and the
/// build metadata after `+` (the commit) does not count.
#[derive(Debug, Clone)]
pub struct Version(semver::Version);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        semver::Version::parse(text).ok().map(Self)
    }

    /// Built from the main branch by CI, not a release, see `MAIN_BUILD_TAG`.
    pub fn is_main_build(&self) -> bool {
        self.0.pre.as_str().starts_with("main.")
    }
}

/// As written, with its build metadata: `0.4.1-main.214+g1a2b3c4`.
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A version `tsmusic update` may install: the tag of its release and its version.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub tag: String,
    pub version: Version,
}

impl Candidate {
    /// A release, from its tag `v0.3.0`. `None` for a tag that is no version.
    pub fn release(tag: String) -> Option<Self> {
        let version = Version::parse(tag.strip_prefix('v')?)?;
        Some(Self { tag, version })
    }

    /// The newest build of main, with the version of its `VERSION` file.
    pub fn main_build(version: Version) -> Self {
        Self {
            tag: MAIN_BUILD_TAG.to_owned(),
            version,
        }
    }

    pub fn is_main_build(&self) -> bool {
        self.tag == MAIN_BUILD_TAG
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp_precedence(&other.0)
    }
}

/// What `tsmusic update` does with the version it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    Install,
    UpToDate,
    /// The running build is newer, e.g. a build of main after the latest release.
    RunningIsNewer,
}

/// `chosen` = a release picked with `--version`, which is installed even when older.
pub fn update_action(
    running: &Version,
    target: &Version,
    chosen: bool,
    force: bool,
) -> UpdateAction {
    if force {
        UpdateAction::Install
    } else if target == running {
        UpdateAction::UpToDate
    } else if target < running && !chosen {
        UpdateAction::RunningIsNewer
    } else {
        UpdateAction::Install
    }
}

/// The `deno` build for `std::env::consts::ARCH`, also the name of the bot's build.
pub fn deno_target(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("x86_64-unknown-linux-gnu"),
        "aarch64" => Some("aarch64-unknown-linux-gnu"),
        _ => None,
    }
}

/// The sum of `file` from a sums file (`<sha256>  <name>` per line, `*` before the name in
/// binary mode).
pub fn expected_hash<'a>(sums: &'a str, file: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let hash = words.next()?;
        let name = words.next()?.trim_start_matches('*');
        (name == file).then_some(hash)
    })
}

/// Something setup installs with the package manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Package {
    Ffmpeg,
    Python,
    Curl,
}

impl Package {
    /// The program that shows the package is there.
    pub fn program(self) -> &'static str {
        match self {
            Package::Ffmpeg => "ffmpeg",
            Package::Python => "python3",
            Package::Curl => "curl",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Apt,
    Dnf,
    Pacman,
}

impl PackageManager {
    const ALL: [PackageManager; 3] = [
        PackageManager::Apt,
        PackageManager::Dnf,
        PackageManager::Pacman,
    ];

    /// The first one whose program `exists`.
    pub fn detect(exists: impl Fn(&str) -> bool) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|manager| exists(manager.program()))
    }

    pub fn program(self) -> &'static str {
        match self {
            PackageManager::Apt => "apt-get",
            PackageManager::Dnf => "dnf",
            PackageManager::Pacman => "pacman",
        }
    }

    /// The name of `package` in this distribution. Fedora ships ffmpeg as `ffmpeg-free`.
    pub fn package_name(self, package: Package) -> &'static str {
        match (self, package) {
            (PackageManager::Dnf, Package::Ffmpeg) => "ffmpeg-free",
            (PackageManager::Pacman, Package::Python) => "python",
            (_, Package::Ffmpeg) => "ffmpeg",
            (_, Package::Python) => "python3",
            (_, Package::Curl) => "curl",
        }
    }

    /// The commands that install `packages` without asking. apt refreshes its lists first.
    pub fn install_commands(self, packages: &[Package]) -> Vec<Vec<&'static str>> {
        let install = |args: &[&'static str]| {
            let names = packages.iter().map(|package| self.package_name(*package));
            args.iter().copied().chain(names).collect()
        };
        match self {
            PackageManager::Apt => vec![
                vec!["apt-get", "update", "-q"],
                install(&["apt-get", "install", "-y", "-q"]),
            ],
            PackageManager::Dnf => vec![install(&["dnf", "install", "-y"])],
            PackageManager::Pacman => vec![install(&["pacman", "-S", "--needed", "--noconfirm"])],
        }
    }
}

/// The packages `tools` need, each once. A package whose program `exists` is left out,
/// except ffmpeg when it was chosen: then the admin wants it installed or updated.
pub fn packages(tools: &[Tool], exists: impl Fn(&str) -> bool) -> Vec<Package> {
    let mut packages = Vec::new();
    for tool in tools {
        for package in tool.packages() {
            let wanted = *package == Package::Ffmpeg || !exists(package.program());
            if wanted && !packages.contains(package) {
                packages.push(*package);
            }
        }
    }
    packages
}

/// What is chosen at first: the missing tools, or all of them for `--update`.
pub fn preselected(installed: &[(Tool, Option<String>)], update: bool) -> Vec<Tool> {
    installed
        .iter()
        .filter(|(_, version)| update || version.is_none())
        .map(|(tool, _)| *tool)
        .collect()
}

/// The config template with the state in `/var/lib/tsmusic`. The secrets file is relative
/// to the config, so it is `/etc/tsmusic/secrets.toml` already.
pub fn config_file(template: &str, server: Option<&Server>) -> String {
    let mut text = replace_line(
        template,
        "state_dir = \"state\"",
        &format!("state_dir = \"{STATE_DIR}\""),
    );
    if let Some(server) = server {
        text = replace_line(
            &text,
            "address = \"localhost\"",
            &format!("address = {}", toml_string(&server.address)),
        );
        text = replace_line(
            &text,
            "nickname = \"MusicBot\"",
            &format!("nickname = {}", toml_string(&server.nickname)),
        );
        if let Some(channel) = &server.home_channel {
            let value = match channel.parse::<u64>() {
                Ok(id) => id.to_string(),
                Err(_) => toml_string(channel),
            };
            text = replace_line(
                &text,
                "# home_channel = 22",
                &format!("home_channel = {value}"),
            );
        }
        text = replace_line(&text, "bots = 1 ", &format!("bots = {:<2}", server.bots));
    }
    text
}

/// The secrets template with the passwords given on the first setup.
pub fn secrets_file(template: &str, passwords: &Passwords) -> SecretString {
    let mut text = template.to_owned();
    for (key, password) in [
        ("server_password", &passwords.server),
        ("channel_password", &passwords.channel),
    ] {
        if let Some(password) = password {
            text = replace_line(
                &text,
                &format!("# {key} = \"\""),
                &format!("{key} = {}", toml_string(password.expose_secret())),
            );
        }
    }
    SecretString::from(text)
}

/// What the admin answers on the first setup, written into the new config.
#[derive(Debug)]
pub struct Server {
    pub address: String,
    pub nickname: String,
    /// An ID or a name, `None` for the default channel of the server.
    pub home_channel: Option<String>,
    /// `fleet.bots`.
    pub bots: NonZeroU8,
}

/// The answer to how many bots run, `fleet.bots`.
pub fn parse_bots(text: &str) -> Result<NonZeroU8, String> {
    text.trim()
        .parse::<NonZeroU8>()
        .ok()
        .filter(|bots| bots.get() <= MAX_BOTS)
        .ok_or_else(|| format!("a number from 1 to {MAX_BOTS}"))
}

/// The passwords of the first setup, `None` when left empty.
#[derive(Debug, Default)]
pub struct Passwords {
    pub server: Option<SecretString>,
    pub channel: Option<SecretString>,
}

/// `text` with the start `from` of one line replaced by `to`, the rest of the line kept.
/// Only the start of a line counts, so an answer already in the text that contains `from`
/// is left alone. A template without exactly one such line is a bug.
fn replace_line(text: &str, from: &str, to: &str) -> String {
    assert_eq!(
        text.lines().filter(|line| line.starts_with(from)).count(),
        1,
        "the template has one line starting with {from}"
    );
    text.split_inclusive('\n')
        .map(|line| match line.strip_prefix(from) {
            Some(rest) => format!("{to}{rest}"),
            None => line.to_owned(),
        })
        .collect()
}

/// `value` as a TOML string, quoted and escaped.
fn toml_string(value: &str) -> String {
    toml_edit::Value::from(value).to_string()
}

/// Where setup put the bot, shown at the end.
pub fn locations(service: bool, encryption: Encryption) -> String {
    let mut secrets = encryption.secrets_location().to_owned();
    if encryption.is_encrypted() {
        secrets.push_str(" (encrypted, `sudo tsmusic secrets edit`)");
    }
    let mut lines = vec![
        format!("config     {CONFIG_FILE}"),
        format!("secrets    {secrets}"),
        format!("state      {STATE_DIR}"),
        format!("binary     {BIN}"),
        format!("user       {SERVICE}"),
    ];
    if service {
        lines.push(format!("unit       {UNIT_FILE}"));
    }
    lines.join("\n")
}

/// What setup finds of the secrets before it changes anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretsFound {
    /// Neither file, setup writes new secrets.
    Nothing,
    /// The service reads the plain file. A `secrets.cred` next to it without the drop-in is
    /// left over from a run of setup that stopped half way.
    Plain { leftover_cred: bool },
    /// The service reads `secrets.cred`, or would once setup writes the drop-in. A plain
    /// file next to it is not read.
    Encrypted { ignored_plain: bool },
}

impl SecretsFound {
    pub fn new(plain: bool, cred: bool, drop_in: bool) -> Self {
        match (plain, cred, drop_in) {
            (false, false, _) => Self::Nothing,
            (true, false, _) => Self::Plain {
                leftover_cred: false,
            },
            (true, true, false) => Self::Plain {
                leftover_cred: true,
            },
            (plain, true, _) => Self::Encrypted {
                ignored_plain: plain,
            },
        }
    }
}

/// What happens to the encryption of the secrets with systemd credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encryption {
    /// A plain `secrets.toml`, unchanged.
    Plain,
    /// Encrypted in `secrets.cred`, unchanged.
    Kept,
    /// Encrypted now, the plain file goes.
    Encrypt,
    /// Plain again, `secrets.cred` goes.
    Decrypt,
}

impl Encryption {
    /// Encrypted secrets can be kept or decrypted wherever `systemd-creds` runs, new ones are
    /// offered only for the service and are off unless chosen. `--yes` changes nothing.
    /// `ask` gets the question and its default answer.
    pub fn choose(
        encrypted: bool,
        can_encrypt: bool,
        service: bool,
        yes: bool,
        ask: impl FnOnce(&'static str, bool) -> std::io::Result<bool>,
    ) -> std::io::Result<Self> {
        Ok(match (encrypted, can_encrypt) {
            (true, false) => Self::Kept,
            (true, true) if yes => Self::Kept,
            (true, true) => {
                if ask("Keep the secrets encrypted with systemd credentials?", true)? {
                    Self::Kept
                } else {
                    Self::Decrypt
                }
            }
            (false, true) if service && !yes => {
                if ask("Encrypt the secrets with systemd credentials?", false)? {
                    Self::Encrypt
                } else {
                    Self::Plain
                }
            }
            (false, _) => Self::Plain,
        })
    }

    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::Kept | Self::Encrypt)
    }

    /// The service reads the secrets from another file, so a running one restarts.
    pub fn changes_files(self) -> bool {
        matches!(self, Self::Encrypt | Self::Decrypt)
    }

    /// Where the service reads the secrets afterwards.
    pub fn secrets_location(self) -> &'static str {
        if self.is_encrypted() {
            SECRETS_CRED
        } else {
            SECRETS_FILE
        }
    }

    /// The file of secrets the service no longer reads, removed at the end.
    pub fn replaced_secrets(self, found: SecretsFound) -> Option<&'static str> {
        match (self, found) {
            (Self::Encrypt, SecretsFound::Plain { .. }) => Some(SECRETS_FILE),
            (Self::Decrypt, _) => Some(SECRETS_CRED),
            (
                Self::Plain,
                SecretsFound::Plain {
                    leftover_cred: true,
                },
            ) => Some(SECRETS_CRED),
            _ => None,
        }
    }
}

/// The drop-in that gives the service the encrypted secrets.
pub fn drop_in_file() -> String {
    format!(
        "\
# Written by `tsmusic setup`: the secrets are encrypted, `sudo tsmusic secrets edit` changes them.
[Service]
LoadCredentialEncrypted={CREDENTIAL_NAME}:{SECRETS_CRED}
"
    )
}

/// `systemd-creds --version` of a systemd that can encrypt the secrets.
pub fn creds_supported(version_text: &str) -> bool {
    systemd_version(version_text).is_some_and(|version| version >= MIN_SYSTEMD_CREDS)
}

/// The version in the first line of `systemd-creds --version`, `systemd 252 (252.30-1)`.
pub fn systemd_version(text: &str) -> Option<u32> {
    text.lines()
        .next()?
        .strip_prefix("systemd ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// The systemd unit. Restarts after a crash, not when every bot stays off after too many
/// restarts of its own (a ban), see `NoBotLeft`.
/// The bot may write only the state directory and the config directory, the second for
/// `!config set`.
pub fn unit_file() -> String {
    format!(
        "\
# Written by `tsmusic setup`, which overwrites it on the next run.
# Change it with `systemctl edit tsmusic` instead.
[Unit]
Description=TeamSpeak music bot
Wants=network-online.target
After=network-online.target
StartLimitIntervalSec=300
StartLimitBurst=5

[Service]
User={SERVICE}
Group={SERVICE}
ExecStart={BIN} --config {CONFIG_FILE} run
# `systemctl reload tsmusic` reads the config again, like `!config reload`.
ExecReload=/bin/kill -HUP $MAINPID
# Each track decodes on a new thread, and glibc keeps the freed frames in an arena per
# thread: with two arenas the bot stays near 15 MB instead of 35-40 MB after song changes.
Environment=MALLOC_ARENA_MAX=2
Restart=on-failure
RestartSec=10s
# Every bot stays off after too many restarts of its own, a ban for example.
RestartPreventExitStatus={NO_BOT_LEFT}
StateDirectory={SERVICE}
StateDirectoryMode=0700
NoNewPrivileges=yes
ProtectSystem=strict
ReadWritePaths={CONFIG_DIR}
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictNamespaces=yes
RestrictRealtime=yes
RestrictSUIDSGID=yes
LockPersonality=yes
CapabilityBoundingSet=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
SystemCallArchitectures=native

[Install]
WantedBy=multi-user.target
",
        NO_BOT_LEFT = crate::fleet::NoBotLeft::EXIT_CODE,
    )
}

#[cfg(test)]
mod tests;
