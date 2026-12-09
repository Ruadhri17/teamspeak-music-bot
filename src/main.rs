//! Entry point: CLI (`run`, `yt-check`, `check-config`, `setup`, `update`, `secrets edit`),
//! loading config and secrets, starting the two tasks (the TeamSpeak client and the bot) and
//! wiring them with channels.

mod audio;
mod bot;
mod chat;
mod cli;
mod commands;
mod config;
mod deps;
mod events;
mod logging;
mod permissions;
mod player;
mod process;
mod secrets;
mod sources;
mod teamspeak;
mod template;
#[cfg(test)]
mod test_util;

use std::{sync::Arc, time::Duration};

use clap::Parser;

use bot::{Bot, BotChannels};
use cli::{Cli, Command};
use config::{Config, ConfigLocation, LogLevel};
use deps::{MIN_FFMPEG_MAJOR, check_cookies, check_dependencies, ffmpeg_too_old};
use player::AudioLauncher;
use secrets::Secrets;
use teamspeak::{AudioControl, Client, ClientChannels, Heard};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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
                 ffmpeg {MIN_FFMPEG_MAJOR}.0 or newer, YouTube and SoundCloud work"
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
    let (heard_tx, heard_rx) = watch::channel(Heard::default());
    // From here on the running config, the actors read it from the channel.
    let (config_tx, config_rx) = watch::channel(Arc::new(config));
    tokio::spawn(logging::follow(config_rx.clone(), log, log_level));

    let channels = ClientChannels {
        events: events_tx,
        client_events: client_events_tx,
        requests: requests_rx,
        frames: frames_rx,
        control: control_rx,
        heard: heard_tx,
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
            heard: heard_rx,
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
