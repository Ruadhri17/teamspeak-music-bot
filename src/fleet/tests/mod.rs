mod launcher;
mod pool;
mod running;
mod supervisor;

use std::{num::NonZeroU8, time::Duration};

use tokio::{sync::mpsc, time::sleep};
use tokio_util::sync::CancellationToken;
use tracing::Span;

use super::running::Running;
use crate::{
    config::BotNumber,
    teamspeak::{TeamspeakError, TeamspeakResult},
};

struct Fixture {
    running: Running,
    reloads: mpsc::Receiver<()>,
    shutdown: CancellationToken,
}

fn spawned(
    client: impl Future<Output = TeamspeakResult<()>> + Send + 'static,
    bot: impl Future<Output = ()> + Send + 'static,
    shutdown: CancellationToken,
) -> Fixture {
    let (reload, reloads) = mpsc::channel(1);
    Fixture {
        running: Running::new(
            tokio::spawn(client),
            tokio::spawn(bot),
            reload,
            shutdown.clone(),
            Span::none(),
        ),
        reloads,
        shutdown,
    }
}

fn leaves_when_told(
    shutdown: &CancellationToken,
    after: Duration,
) -> impl Future<Output = TeamspeakResult<()>> + use<> {
    let shutdown = shutdown.clone();
    async move {
        shutdown.cancelled().await;
        sleep(after).await;
        Ok(())
    }
}

fn ends_with_its_client(
    shutdown: &CancellationToken,
    after: Duration,
) -> impl Future<Output = ()> + use<> {
    let shutdown = shutdown.clone();
    async move {
        shutdown.cancelled().await;
        sleep(after).await;
    }
}

fn closed() -> TeamspeakError {
    TeamspeakError::Closed("kicked by Admin".into())
}

fn bot(n: u8) -> BotNumber {
    NonZeroU8::new(n).unwrap().into()
}
