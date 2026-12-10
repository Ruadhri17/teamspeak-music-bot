//! Fleet: the bots of this process and what they share.
//!
//! - `mod.rs`: starting the bots of `fleet.bots`, what they share, reloading and stopping
//!   all of them
//! - `running`: one bot, its TeamSpeak client and its bot actor as two tasks

mod running;
#[cfg(test)]
mod tests;

use std::{path::PathBuf, sync::Arc};

use anyhow::Context;
use futures::future::{join_all, select_all};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{Span, info, info_span, warn};

use crate::{
    bot::FleetLink,
    config::{BOTS_DIR, BotNumber, Config, ConfigLocation},
    secrets::TeamspeakSecrets,
};
use running::Running;

pub struct Fleet {
    /// From `bot1`, in order, never empty.
    bots: Vec<(BotNumber, Running)>,
    /// Each bot runs with a child of it, so a bot can be stopped alone and this stops all.
    shutdown: CancellationToken,
}

/// What a bot starts with, see `Fleet::launch`.
pub(super) struct Plan {
    pub number: BotNumber,
    pub config: Config,
    /// Where the bot reads and writes its config.
    pub location: ConfigLocation,
    /// The file of its TeamSpeak identity, see `identity_file`.
    pub identity: PathBuf,
    pub link: FleetLink,
    /// Its log lines carry its name, unless it is the only bot.
    pub span: Span,
}

impl Fleet {
    /// Starts the bots of `fleet.bots`. `config` is the config of `bot1` with the proxy of
    /// the secrets, the other bots read their files from `location` and get the same proxy.
    /// All files are read before the first bot connects.
    pub async fn start(
        config: Config,
        location: &ConfigLocation,
        secrets: &TeamspeakSecrets,
    ) -> anyhow::Result<Self> {
        let plans = plans(config, location)?;
        Self::launch(plans, |plan, shutdown| {
            Ok(Running::start(plan, secrets, shutdown)?)
        })
        .await
    }

    /// Starts the bots of `plans` with `start`. When a bot does not start, the bots started
    /// before it leave the server again.
    async fn launch(
        plans: Vec<Plan>,
        mut start: impl FnMut(Plan, CancellationToken) -> anyhow::Result<Running>,
    ) -> anyhow::Result<Self> {
        let lone = plans.len() == 1;
        let mut fleet = Self {
            bots: Vec::with_capacity(plans.len()),
            shutdown: CancellationToken::new(),
        };
        for plan in plans {
            let number = plan.number;
            let started = start(plan, fleet.shutdown.child_token());
            // A lone bot tells its errors as before, without its name.
            let started = if lone {
                started
            } else {
                started.with_context(|| format!("{number} did not start"))
            };
            match started {
                Ok(running) => fleet.bots.push((number, running)),
                Err(err) => {
                    fleet.stop().await;
                    return Err(err);
                }
            }
        }
        Ok(fleet)
    }

    /// The running config of `bot1`, the log level follows it. The level is the same for
    /// all bots.
    pub fn config(&self) -> watch::Receiver<Arc<Config>> {
        self.bots[0].1.config()
    }

    /// SIGHUP: every bot reads its config again.
    pub fn reload(&self) {
        for (number, bot) in &self.bots {
            if !bot.reload() {
                warn!("{number} is not running, its config is not reloaded");
            }
        }
    }

    /// Waits until a bot stops on its own and tells why, see `Running::stopped`. Safe to
    /// drop at any `await`, like `Running::stopped`.
    /// TODO: keep the other bots running when one is kicked or banned.
    pub async fn stopped(&mut self) -> anyhow::Result<()> {
        if let [(_, bot)] = self.bots.as_mut_slice() {
            return bot.stopped().await;
        }
        let stopped = self.bots.iter_mut().map(|(number, bot)| {
            let number = *number;
            Box::pin(async move {
                bot.stopped()
                    .await
                    .with_context(|| format!("{number} stopped"))
            })
        });
        // Never empty, see `bots`.
        select_all(stopped).await.0
    }

    /// Stops the bots and waits a while for their clients to leave the server, all at once.
    pub async fn stop(self) {
        self.shutdown.cancel();
        join_all(self.bots.into_iter().map(|(_, bot)| bot.stop())).await;
    }
}

/// What each bot of `fleet.bots` starts with. `first` is the config of `bot1`, the others
/// read their files from `location`. Every bot shares one `FleetLink`, with its own number.
fn plans(first: Config, location: &ConfigLocation) -> anyhow::Result<Vec<Plan>> {
    let bots = first.fleet.bots;
    let lone = bots.get() == 1;
    let link = FleetLink::new(first.sources.max_parallel_lookups);
    let mut plans = Vec::with_capacity(bots.get().into());
    for number in BotNumber::all(bots) {
        let location = location.for_bot(number).with_running(bots);
        let config = if number == BotNumber::FIRST {
            first.clone()
        } else {
            let mut config = location
                .load()
                .with_context(|| format!("{number} did not start"))?;
            if let Some(own) = location.own_file() {
                info!("{number} has its own file {}", own.display());
            }
            config.sources.youtube.proxy = first.sources.youtube.proxy.clone();
            config
        };
        // A lone bot logs as before, without its name on every line.
        let span = if lone {
            Span::none()
        } else {
            info_span!("bot", name = %number)
        };
        plans.push(Plan {
            number,
            identity: identity_file(&config, number),
            config,
            location,
            link: FleetLink {
                number,
                ..link.clone()
            },
            span,
        });
    }
    Ok(plans)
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
