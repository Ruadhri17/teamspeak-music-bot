//! Fleet: the bots of this process and what they share.
//!
//! - `mod.rs`: what the bots share, reloading and stopping all of them
//! - `running`: one bot, its TeamSpeak client and its bot actor as two tasks
//!
//! TODO: more bots, each with its own config file and identity.

mod running;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::{
    config::{Config, ConfigLocation},
    secrets::TeamspeakSecrets,
    teamspeak::TeamspeakResult,
};
use running::Running;

pub struct Fleet {
    bot: Running,
    /// Each bot runs with a child of it, so a bot can be stopped alone and this stops all.
    shutdown: CancellationToken,
}

impl Fleet {
    /// Starts the bot with `config`. `location` is where its `!config` reads and writes.
    pub fn start(
        config: Config,
        location: ConfigLocation,
        secrets: &TeamspeakSecrets,
    ) -> TeamspeakResult<Self> {
        // The lookups run on this machine, so their limit holds for all bots together.
        let lookup_slots = Arc::new(Semaphore::new(config.sources.max_parallel_lookups.get()));
        let shutdown = CancellationToken::new();
        let bot = Running::start(
            config,
            location,
            secrets,
            lookup_slots,
            shutdown.child_token(),
        )?;
        Ok(Self { bot, shutdown })
    }

    /// The running config of the bot, the log level follows it.
    pub fn config(&self) -> watch::Receiver<Arc<Config>> {
        self.bot.config()
    }

    /// SIGHUP: the bot reads its config again.
    pub fn reload(&self) {
        if !self.bot.reload() {
            warn!("the bot is not running, its config is not reloaded");
        }
    }

    /// Waits until the bot stops on its own and tells why, see `Running::stopped`.
    pub async fn stopped(&mut self) -> anyhow::Result<()> {
        self.bot.stopped().await
    }

    /// Stops the bot and waits a while for its client to leave the server.
    pub async fn stop(self) {
        self.shutdown.cancel();
        self.bot.stop().await;
    }
}
