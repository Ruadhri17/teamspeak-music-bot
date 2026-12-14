//! Entry point: CLI (`run`, `yt-check`, `check-config`, `setup`, `update`, `secrets edit`),
//! loading config and secrets, starting the bots (see `fleet`) and passing them the signals.

mod audio;
mod bot;
mod chat;
mod cli;
mod commands;
mod config;
mod deps;
mod events;
mod fleet;
mod logging;
mod permissions;
mod player;
mod process;
mod roster;
mod secrets;
mod sources;
mod teamspeak;
mod template;
#[cfg(test)]
mod test_util;

use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, Command};
use config::{BotNumber, Config, ConfigLocation, LogLevel};
use deps::{MIN_FFMPEG_MAJOR, check_avatar, check_cookies, check_dependencies, ffmpeg_too_old};
use fleet::{Fleet, NoBotLeft};
use secrets::Secrets;
use tokio::signal::unix::{SignalKind, signal};
use tracing::{info, warn};

#[tokio::main]
async fn main() -> ExitCode {
    match command().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // As `anyhow` prints it when `main` returns the error.
            eprintln!("Error: {err:?}");
            if err.downcast_ref::<NoBotLeft>().is_some() {
                ExitCode::from(NoBotLeft::EXIT_CODE)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

async fn command() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let location = ConfigLocation::new(cli.config_file()?)?;

    match cli.command {
        Command::Run => run(&location, cli.log_level).await,
        Command::CheckConfig => cli::check_config(&location),
        Command::YtCheck { query, full } => {
            cli::yt_check::run(&location, cli.log_level, &query.join(" "), full).await
        }
        Command::Setup(options) => cli::setup::run(options),
        Command::Update(options) => cli::setup::update::run(options),
        Command::Secrets(cli::SecretsCommand::Edit) => cli::setup::credentials::edit(),
    }
}

/// Hands the proxy from the secrets to the YouTube source, which keeps it with its config.
fn use_proxy(config: &mut Config, secrets: &Secrets) {
    config.sources.youtube.proxy = secrets.youtube.proxy.clone();
    if let Some(proxy) = &config.sources.youtube.proxy {
        info!("YouTube goes through the proxy {}", proxy.redacted());
    }
}

async fn run(location: &ConfigLocation, log_level: Option<LogLevel>) -> anyhow::Result<()> {
    let first = location.for_bot(BotNumber::FIRST);
    let mut config = first.load()?;
    let log = logging::init(log_level, config.logging.level);
    info!(
        "tsmusic {}, using config file {}",
        cli::VERSION,
        first.file_path().display()
    );
    if let Some(own) = first.own_file() {
        info!("bot1 has its own file {}", own.display());
    }
    for (name, version) in check_dependencies(&config)? {
        info!("{name}: {version}");
        if name == "ffmpeg" && ffmpeg_too_old(&version) {
            warn!(
                "ffmpeg {version} is too old: local files and the sounds of events need \
                 ffmpeg {MIN_FFMPEG_MAJOR}.0 or newer, YouTube and SoundCloud work"
            );
        }
    }

    let secrets = Secrets::load(&config.paths.secrets_file)?;
    use_proxy(&mut config, &secrets);
    check_cookies(&config)?;
    check_avatar(&config)?;

    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    // `systemctl reload tsmusic`. Without a handler SIGHUP would end the bot.
    let mut sighup = signal(SignalKind::hangup())?;

    let mut fleet = Fleet::start(config, location, secrets.teamspeak).await?;
    tokio::spawn(logging::follow(fleet.config(), log, log_level));

    let result = loop {
        tokio::select! {
            _ = sighup.recv() => {
                info!("SIGHUP received, reloading the config");
                fleet.reload();
            }
            _ = sigint.recv() => {
                info!("SIGINT received, shutting down");
                break Ok(());
            }
            _ = sigterm.recv() => {
                info!("SIGTERM received, shutting down");
                break Ok(());
            }
            // Every bot stays off, see `NoBotLeft`.
            result = fleet.stopped() => break result,
        }
    };

    fleet.stop().await;
    result
}
