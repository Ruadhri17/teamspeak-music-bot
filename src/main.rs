//! Entry point: CLI (`init`, `run`, `yt-check`, `check-config`, `setup`, `update`), loading
//! config and secrets, starting the two tasks (the TeamSpeak client and the bot) and wiring
//! them with channels.

mod audio;
mod bot;
mod chat;
mod cli;
mod commands;
mod config;
mod events;
mod logging;
mod permissions;
mod player;
mod process;
mod secrets;
mod sources;
mod teamspeak;
mod template;

use std::{
    path::Path,
    process::{Command as Process, Stdio},
    sync::Arc,
    time::Duration,
};

use anyhow::Context;
use clap::Parser;

use bot::{Bot, BotChannels};
use cli::{Cli, Command};
use config::{Config, ConfigLocation, LogLevel};
use player::AudioLauncher;
use secrets::Secrets;
use teamspeak::{AudioControl, Client, ClientChannels};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let location = ConfigLocation::new(cli.config)?;

    match cli.command {
        Command::Init { force } => cli::init(&location, force),
        Command::Run => run(&location, cli.log_level).await,
        Command::CheckConfig => cli::check_config(&location),
        Command::YtCheck { query, full } => {
            cli::yt_check::run(&location, cli.log_level, &query.join(" "), full).await
        }
        Command::Setup(options) => cli::setup::run(options),
        Command::Update(options) => cli::setup::update::run(options),
    }
}

/// An external program the bot runs.
struct Program<'a> {
    name: &'static str,
    path: &'a Path,
    version_flag: &'static str,
    /// Where the path comes from, shown when the program is missing.
    origin: String,
}

/// Runs `--version` of every external program, so a missing one stops the bot at start,
/// not at the first `!song add`. Returns the version each program printed.
/// deno has no config key: `yt-dlp` looks for it in `PATH`, so this checks the same place.
fn check_dependencies(config: &Config) -> anyhow::Result<Vec<(&'static str, String)>> {
    let yt_dlp = &config.sources.youtube.yt_dlp_path;
    program_versions(&[
        Program {
            name: "ffmpeg",
            path: &config.paths.ffmpeg_path,
            version_flag: "-version",
            origin: format!("paths.ffmpeg_path = {:?}", config.paths.ffmpeg_path),
        },
        Program {
            name: "yt-dlp",
            path: yt_dlp,
            version_flag: "--version",
            origin: format!("sources.youtube.yt_dlp_path = {yt_dlp:?}"),
        },
        Program {
            name: "deno",
            path: Path::new("deno"),
            version_flag: "--version",
            origin: "looked up in PATH, needed by yt-dlp".into(),
        },
    ])
}

/// A configured cookie file must exist and be private to the bot's user, checked at start
/// like the secrets. The bot reads it again for every run of `yt-dlp` that uses it.
fn check_cookies(config: &Config) -> anyhow::Result<()> {
    if let Some(path) = &config.sources.youtube.cookies_file {
        sources::cookies::check(path).context("sources.youtube.cookies_file")?;
        info!("YouTube cookies: {}", path.display());
    }
    Ok(())
}

/// Hands the proxy from the secrets to the YouTube source, which keeps it with its config.
fn use_proxy(config: &mut Config, secrets: &Secrets) {
    config.sources.youtube.proxy = secrets.youtube.proxy.clone();
    if let Some(proxy) = &config.sources.youtube.proxy {
        info!("yt-dlp goes through the proxy {}", proxy.redacted());
    }
}

/// The version in the first line of `--version`: the word after `version` when it has a
/// digit (`ffmpeg version n8.1.3-41-g...` gives `n8.1.3-41-g...`), otherwise the first word
/// starting with a digit (`deno 2.9.8 (stable, ...)` gives `2.9.8`). The whole line if
/// there is none.
fn version_number(line: &str) -> &str {
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .windows(2)
        .find(|pair| pair[0] == "version" && pair[1].contains(|c: char| c.is_ascii_digit()))
        .map(|pair| pair[1])
        .or_else(|| {
            words
                .iter()
                .copied()
                .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        })
        .unwrap_or(line.trim())
}

/// Older ffmpeg cannot read a file given as its stdin (`-fd`), which local files and the
/// sounds of events need. Streams work with any version.
const MIN_FFMPEG_MAJOR: u32 = 6;

/// `version` from `version_number` is below `MIN_FFMPEG_MAJOR`: `5.1.9-0+deb12u1` is,
/// `n8.1.3-41-g...` is not. A build from git (`N-...`) has no version to tell, it passes.
fn ffmpeg_too_old(version: &str) -> bool {
    let digits: String = version
        .strip_prefix('n')
        .unwrap_or(version)
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits
        .parse::<u32>()
        .is_ok_and(|major| major < MIN_FFMPEG_MAJOR)
}

/// Lists every missing program at once, so a new setup is fixed in one go.
fn program_versions(programs: &[Program]) -> anyhow::Result<Vec<(&'static str, String)>> {
    let mut versions = Vec::new();
    let mut missing = Vec::new();
    for program in programs {
        let output = Process::new(program.path)
            .arg(program.version_flag)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        match output {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let first_line = stdout.lines().next().unwrap_or_default();
                versions.push((program.name, version_number(first_line).to_owned()));
            }
            Ok(output) => missing.push(format!(
                "{} exited with {} ({})",
                program.name, output.status, program.origin
            )),
            Err(err) => missing.push(format!(
                "{} cannot be started: {err} ({})",
                program.name, program.origin
            )),
        }
    }
    if missing.is_empty() {
        Ok(versions)
    } else {
        anyhow::bail!("missing programs:\n  {}", missing.join("\n  "))
    }
}

async fn run(location: &ConfigLocation, log_level: Option<LogLevel>) -> anyhow::Result<()> {
    let mut config = location.load()?;
    let log = logging::init(log_level, config.logging.level);
    info!(
        "tsmusic {}, using config file {}",
        cli::VERSION,
        location.file_path().display()
    );
    for (name, version) in check_dependencies(&config)? {
        info!("{name}: {version}");
        if name == "ffmpeg" && ffmpeg_too_old(&version) {
            warn!(
                "ffmpeg {version} is too old: local files and the sounds of events need \
                 ffmpeg {MIN_FFMPEG_MAJOR}.0 or newer, YouTube works"
            );
        }
    }

    let secrets = Secrets::load(&config.paths.secrets_file)?;
    use_proxy(&mut config, &secrets);
    check_cookies(&config)?;

    let shutdown = CancellationToken::new();

    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    // `systemctl reload tsmusic`. Without a handler SIGHUP would end the bot.
    let mut sighup = signal(SignalKind::hangup())?;
    // One waiting reload is enough, a second SIGHUP before it ran reads the same file.
    let (reload_tx, reload_rx) = mpsc::channel(1);

    let (events_tx, events_rx) = mpsc::channel(64);
    // Unbounded: the client never waits and nothing is lost, see `ClientEvent`.
    let (client_events_tx, client_events_rx) = mpsc::unbounded_channel();
    let (requests_tx, requests_rx) = mpsc::channel(64);
    // `audio.max_buffer` of audio waits for the client, the audio thread blocks when it is full.
    let (frames_tx, frames_rx) = mpsc::channel(audio::frames_in(config.audio.max_buffer));

    let (control_tx, control_rx) = watch::channel(AudioControl::default());
    // From here on the running config, the actors read it from the channel.
    let (config_tx, config_rx) = watch::channel(Arc::new(config));
    tokio::spawn(logging::follow(config_rx.clone(), log, log_level));

    let channels = ClientChannels {
        events: events_tx,
        client_events: client_events_tx,
        requests: requests_rx,
        frames: frames_rx,
        control: control_rx,
        config: config_rx.clone(),
    };
    let client = Client::new(&secrets.teamspeak, channels, shutdown.clone())?;
    let mut client = tokio::spawn(client.run());
    let launcher = Box::new(AudioLauncher::new(config_rx, frames_tx));
    let bot = Bot::new(
        BotChannels {
            teamspeak_events: events_rx,
            client_events: client_events_rx,
            teamspeak_requests: requests_tx,
            control: control_tx,
            config: config_tx,
            reload_requests: reload_rx,
        },
        launcher,
        location.clone(),
    );
    // Stops by itself once the client exits and the events channel closes.
    let mut bot = tokio::spawn(bot.run());

    loop {
        tokio::select! {
            _ = sighup.recv() => {
                info!("SIGHUP received, reloading the config");
                // A reload already waiting reads the same file, a second one adds nothing.
                let _ = reload_tx.try_send(());
            }
            _ = sigint.recv() => {
                info!("SIGINT received, shutting down");
                break;
            }
            _ = sigterm.recv() => {
                info!("SIGTERM received, shutting down");
                break;
            }
            result = &mut client => return Ok(result??),
            result = &mut bot => {
                result?;
                // A failed client closes the events channel, which stops the bot too, and
                // this branch may win the race. The client's error is the one that explains it.
                if let Ok(client) = tokio::time::timeout(Duration::from_secs(1), &mut client).await {
                    return Ok(client??);
                }
                // Otherwise the bot panicked while the client runs, which would leave it
                // connected but deaf. Exiting with an error lets systemd restart it.
                anyhow::bail!("the bot stopped while the TeamSpeak client was still running");
            }
        }
    }

    shutdown.cancel();
    match tokio::time::timeout(Duration::from_secs(5), client).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(err))) => warn!(
            "client failed during shutdown: {:#}",
            anyhow::Error::from(err)
        ),
        Ok(Err(err)) => warn!("client task panicked during shutdown: {err}"),
        Err(_) => warn!("client did not stop in 5 seconds, exiting anyway"),
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

    use tempfile::TempDir;

    use super::*;

    /// Written by `cp`, not by this process: a test running a program at the same time
    /// would inherit an open write handle and running the script would fail with ETXTBSY.
    fn script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        let path = dir.path().join(name);
        let source = dir.path().join(format!("{name}.src"));
        fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
        let copied = Process::new("cp").arg(&source).arg(&path).status().unwrap();
        assert!(copied.success());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn program<'a>(name: &'static str, path: &'a Path) -> Program<'a> {
        Program {
            name,
            path,
            version_flag: "--version",
            origin: format!("{name}_path"),
        }
    }

    #[test]
    fn version_number_is_the_first_word_with_a_digit() {
        let cases = [
            (
                "ffmpeg version 7.1.5-0+deb13u1 Copyright (c) 2000-2026",
                "7.1.5-0+deb13u1",
            ),
            (
                "deno 2.9.8 (stable, release, x86_64-unknown-linux-gnu)",
                "2.9.8",
            ),
            ("2026.10.26", "2026.10.26"),
            (
                "ffmpeg version n8.1.3-41-ga8029b6528-20261126 Copyright (c) 2000-2026",
                "n8.1.3-41-ga8029b6528-20261126",
            ),
            ("  no version here ", "no version here"),
            ("", ""),
        ];
        for (line, version) in cases {
            assert_eq!(version_number(line), version, "{line}");
        }
    }

    #[test]
    fn ffmpeg_below_6_is_too_old() {
        for old in ["5.1.9-0+deb12u1", "4.4.2-0ubuntu0.22.04.1", "n5.1"] {
            assert!(ffmpeg_too_old(old), "{old}");
        }
        for new in [
            "6.1.1-3ubuntu5",
            "7.1.5-0+deb13u1",
            "n8.1.3-41-ga8029b6528-20261126",
            "N-112345-gabcdef",
            "10.0",
        ] {
            assert!(!ffmpeg_too_old(new), "{new}");
        }
    }

    #[test]
    fn versions_come_from_the_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = script(
            &dir,
            "ffmpeg",
            "echo 'ffmpeg version 7.1 Copyright (c) the FFmpeg developers'; echo 'built with gcc'",
        );
        let yt_dlp = script(&dir, "yt-dlp", r#"[ "$1" = --version ] && echo 2026.10.26"#);
        let versions =
            program_versions(&[program("ffmpeg", &ffmpeg), program("yt-dlp", &yt_dlp)]).unwrap();
        assert_eq!(
            versions,
            [
                ("ffmpeg", "7.1".to_owned()),
                ("yt-dlp", "2026.10.26".to_owned())
            ]
        );
    }

    #[test]
    fn every_missing_program_is_listed_with_its_origin() {
        let dir = tempfile::tempdir().unwrap();
        let ok = script(&dir, "ok", "echo 1.0");
        let failing = script(&dir, "failing", "exit 3");
        let absent = dir.path().join("absent");
        let err = program_versions(&[
            program("ok", &ok),
            program("failing", &failing),
            program("absent", &absent),
        ])
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("failing exited with exit status: 3 (failing_path)"),
            "{err}"
        );
        assert!(err.contains("absent cannot be started"), "{err}");
        assert!(err.contains("(absent_path)"), "{err}");
        assert!(!err.contains("ok "), "{err}");
    }
}
