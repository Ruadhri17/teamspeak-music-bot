//! Fleet: the bots of this process and what they share.
//!
//! - `mod.rs`: the handle `main` keeps, what a bot starts with and reading the files of the
//!   bots
//! - `supervisor`: the task that starts the bots of `fleet.bots`, starts a stopped bot again
//!   and follows the changes of `fleet.bots`
//! - `pool`: which bots join and leave the server, so that `fleet.ready` free bots wait at
//!   home
//! - `running`: one bot, its TeamSpeak client and its bot actor as two tasks

mod pool;
mod running;
mod supervisor;
#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, future::pending, path::PathBuf, sync::Arc};

use anyhow::Context;
use tokio::{
    sync::{
        mpsc::{self, error::TrySendError},
        watch,
    },
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use tracing::{Span, info, info_span, warn};

use crate::{
    bot::FleetLink,
    config::{BOTS_DIR, BotNumber, Config, ConfigLocation},
    secrets::{Proxy, TeamspeakSecrets},
};
use running::Running;
use supervisor::{Command, Starter, Supervisor};

/// The context of the error of a fleet whose every bot stays off. `main` exits with
/// `NoBotLeft::EXIT_CODE` then, which the unit does not restart.
#[derive(Debug, thiserror::Error)]
#[error("every bot stays off")]
pub struct NoBotLeft;

impl NoBotLeft {
    /// See `RestartPreventExitStatus` in the unit written by setup.
    pub const EXIT_CODE: u8 = 3;
}

/// The bots, run by a task of their own, see `Supervisor`.
pub struct Fleet {
    commands: mpsc::Sender<Command>,
    /// `None` once its result was taken, a finished task must never be polled again.
    task: Option<JoinHandle<anyhow::Result<()>>>,
    config: watch::Receiver<Arc<Config>>,
}

/// What a bot starts with, see `Launcher::plan`.
pub(super) struct Plan {
    pub config: Config,
    /// Where the bot reads and writes its config.
    pub location: ConfigLocation,
    /// The file of its TeamSpeak identity, see `identity_file`.
    pub identity: PathBuf,
    pub link: FleetLink,
    /// Its log lines carry its name.
    pub span: Span,
    /// Gets the running config of the bot and every change of it, see `Fleet::config`.
    pub fleet_config: watch::Sender<Arc<Config>>,
}

impl Fleet {
    /// Starts the bots of `fleet.bots`. `config` is the config of `bot1` with the proxy of
    /// the secrets, the other bots read their files from `location` and get the same proxy.
    /// All files are read before the first bot connects. When a bot does not start, the
    /// bots started before it leave the server again.
    pub async fn start(
        config: Config,
        location: &ConfigLocation,
        secrets: TeamspeakSecrets,
    ) -> anyhow::Result<Self> {
        let bots = config.fleet.bots;
        let (fleet_config, config_rx) = watch::channel(Arc::new(config.clone()));
        let launcher = Launcher::new(config, location, secrets, fleet_config)?;
        let roster = launcher.link.roster.clone();
        let supervisor =
            Supervisor::start(Box::new(launcher), bots, config_rx.clone(), roster).await?;
        Ok(Self::spawn(supervisor, config_rx))
    }

    fn spawn(supervisor: Supervisor, config: watch::Receiver<Arc<Config>>) -> Self {
        // One waiting command is enough, a second SIGHUP before it ran reads the same files.
        let (commands, commands_rx) = mpsc::channel(1);
        Self {
            commands,
            task: Some(tokio::spawn(supervisor.run(commands_rx))),
            config,
        }
    }

    /// The running config of the bot that changed it last. The keys of the fleet, like the
    /// log level and `fleet.bots`, are the same for all bots.
    pub fn config(&self) -> watch::Receiver<Arc<Config>> {
        self.config.clone()
    }

    /// SIGHUP: every bot reads its config again, and a bot that stopped for good tries again.
    pub fn reload(&self) {
        match self.commands.try_send(Command::Reload) {
            // A reload already waits, it reads the same files.
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Closed(_)) => warn!("no bot runs, there is nothing to reload"),
        }
    }

    /// Waits until no bot is left and tells why. Safe to drop at any `await`, `main` waits
    /// for it in `select!` with the signals. Once it has returned, it never returns again.
    pub async fn stopped(&mut self) -> anyhow::Result<()> {
        let Some(task) = self.task.as_mut() else {
            return pending().await;
        };
        let result = task.await;
        self.task = None;
        result.context("the fleet task")?
    }

    /// Stops the bots and waits a while for their clients to leave the server, all at once.
    pub async fn stop(self) {
        let Self { commands, task, .. } = self;
        // The supervisor stops the bots when the channel closes.
        drop(commands);
        let Some(task) = task else {
            return;
        };
        match task.await {
            Ok(Ok(())) => {}
            // It ended before `stopped` told it.
            Ok(Err(err)) => warn!("the fleet stopped: {err:#}"),
            Err(err) => warn!("the fleet task panicked: {err}"),
        }
    }
}

/// Starts the bots for the supervisor: reads the files of a bot and connects it.
struct Launcher {
    location: ConfigLocation,
    /// The configs read before the first bot connected, of the bots that join at once, each
    /// taken by the first start of its bot. Later starts read the files again.
    prepared: BTreeMap<BotNumber, Config>,
    /// From the secrets, each bot gets it.
    proxy: Option<Proxy>,
    secrets: TeamspeakSecrets,
    link: FleetLink,
    fleet_config: watch::Sender<Arc<Config>>,
}

impl Launcher {
    /// Reads the files of every bot of `fleet.bots` but `bot1`, whose config is `first`. A
    /// bot that waits parked reads them again when it joins, they may change until then.
    fn new(
        first: Config,
        location: &ConfigLocation,
        secrets: TeamspeakSecrets,
        fleet_config: watch::Sender<Arc<Config>>,
    ) -> anyhow::Result<Self> {
        let mut launcher = Self {
            location: location.clone(),
            prepared: BTreeMap::new(),
            proxy: first.sources.youtube.proxy.clone(),
            secrets,
            link: FleetLink::new(first.sources.max_parallel_lookups),
            fleet_config,
        };
        // The bots that join at once, see `Pool::at_start`.
        let last_ready = BotNumber::from(first.fleet.ready);
        for number in BotNumber::all(first.fleet.bots).skip(1) {
            let config = launcher
                .read(number)
                .with_context(|| format!("{number} did not start"))?;
            if number <= last_ready {
                launcher.prepared.insert(number, config);
            }
        }
        launcher.prepared.insert(BotNumber::FIRST, first);
        Ok(launcher)
    }

    /// The config of `number` from its files, with the proxy of the secrets, checked like
    /// at the start of the service.
    fn read(&self, number: BotNumber) -> anyhow::Result<Config> {
        let location = self.location.for_bot(number);
        let mut config = location.load()?;
        if let Some(own) = location.own_file() {
            info!("{number} has its own file {}", own.display());
        }
        config.sources.youtube.proxy = self.proxy.clone();
        crate::deps::check_cookies(&config)?;
        crate::deps::check_avatar(&config)?;
        Ok(config)
    }

    /// What `number` starts with.
    fn plan(&mut self, number: BotNumber) -> anyhow::Result<Plan> {
        let config = match self.prepared.remove(&number) {
            Some(config) => config,
            None => self.read(number)?,
        };
        Ok(Plan {
            identity: identity_file(&config, number),
            config,
            location: self.location.for_bot(number),
            link: FleetLink {
                number,
                ..self.link.clone()
            },
            span: info_span!("bot", name = %number),
            fleet_config: self.fleet_config.clone(),
        })
    }
}

impl Starter for Launcher {
    fn start(&mut self, number: BotNumber, shutdown: CancellationToken) -> anyhow::Result<Running> {
        let plan = self.plan(number)?;
        Ok(Running::start(plan, &self.secrets, shutdown)?)
    }
}

/// The identity of `bot`: `teamspeak.identity_file` for `bot1`, as before the fleet, and
/// `bots/botN/identity.toml` in `paths.state_dir` for the others.
fn identity_file(config: &Config, bot: BotNumber) -> PathBuf {
    let state = &config.paths.state_dir;
    if bot == BotNumber::FIRST {
        state.join(&config.teamspeak.identity_file)
    } else {
        state
            .join(BOTS_DIR)
            .join(bot.to_string())
            .join("identity.toml")
    }
}
