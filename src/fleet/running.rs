//! One bot: its TeamSpeak client and its bot actor, each a task, wired with channels.

use std::{future::pending, sync::Arc, time::Duration};

use anyhow::Context;
use tokio::{
    sync::{
        mpsc::{self, error::TrySendError},
        watch,
    },
    task::{JoinError, JoinHandle},
    time::{Instant, timeout, timeout_at},
};
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, Span, warn};

use super::Plan;
use crate::{
    audio,
    bot::{Bot, BotChannels},
    config::Config,
    player::AudioLauncher,
    secrets::TeamspeakSecrets,
    teamspeak::{AudioControl, Client, ClientChannels, Heard, TeamspeakResult},
};

/// How long the client may take to end after the bot task, see `Running::stopped`.
const CLIENT_AFTER_BOT: Duration = Duration::from_secs(1);

/// How long the client may take to leave the server once told to, see `Running::leave`.
const LEAVE_WAIT: Duration = Duration::from_secs(5);

/// How long the bot may take to end after its client, it ends once the events channel closes.
const BOT_AFTER_CLIENT: Duration = Duration::from_secs(1);

pub(super) struct Running {
    /// `None` once its result was taken, a finished task must never be polled again.
    client: Option<JoinHandle<TeamspeakResult<()>>>,
    /// `None` once its result was taken, like `client`.
    bot: Option<JoinHandle<()>>,
    /// When the bot task ended while the client still ran, kept so `stopped` waits for the
    /// client only once in all, also when it is dropped and called again.
    bot_ended: Option<Instant>,
    /// Why the bot stopped, kept until `stopped` returns it, so dropping `stopped` while
    /// the client leaves does not lose it.
    outcome: Option<anyhow::Result<()>>,
    /// Until when `leave` waits for the client, set by its first call.
    leave_by: Option<Instant>,
    reload: mpsc::Sender<()>,
    shutdown: CancellationToken,
    /// Of the bot, also for what `stopped` and `stop` log.
    span: Span,
}

/// The task that ended first, see `Running::why_stopped`.
enum First {
    Client(Result<TeamspeakResult<()>, JoinError>),
    Bot(Result<(), JoinError>),
}

impl Running {
    /// Connects the client and starts both tasks, each in the span of the bot. `shutdown`
    /// stops the client, and the bot stops by itself once the client exits and the events
    /// channel closes.
    pub(super) fn start(
        Plan {
            config,
            location,
            identity,
            link,
            span,
            fleet_config,
        }: Plan,
        secrets: &TeamspeakSecrets,
        shutdown: CancellationToken,
    ) -> TeamspeakResult<Self> {
        // One waiting reload is enough, a second SIGHUP before it ran reads the same file.
        let (reload_tx, reload_rx) = mpsc::channel(1);
        let (events_tx, events_rx) = mpsc::channel(64);
        // Unbounded: the client never waits and nothing is lost, see `ClientEvent`.
        let (client_events_tx, client_events_rx) = mpsc::unbounded_channel();
        let (requests_tx, requests_rx) = mpsc::channel(64);
        // `audio.max_buffer` of audio waits for the client, the audio thread blocks when it
        // is full.
        let (frames_tx, frames_rx) = mpsc::channel(audio::frames_in(config.audio.max_buffer));
        let (control_tx, control_rx) = watch::channel(AudioControl::default());
        let (heard_tx, heard_rx) = watch::channel(Heard::default());
        // From here on the running config, the actors read it from the channel.
        let (config_tx, config_rx) = watch::channel(Arc::new(config));

        link.roster.started(link.number, requests_tx.clone());
        let channels = ClientChannels {
            events: events_tx,
            client_events: client_events_tx,
            requests: requests_rx,
            frames: frames_rx,
            control: control_rx,
            heard: heard_tx,
            config: config_rx.clone(),
            roster: link.roster.clone(),
            number: link.number,
        };
        let client =
            span.in_scope(|| Client::new(secrets, identity, channels, shutdown.clone()))?;
        let launcher = Box::new(AudioLauncher::new(config_rx.clone(), frames_tx));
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
            location,
            link,
        );
        tokio::spawn(forward(config_rx, fleet_config).instrument(span.clone()));
        Ok(Self::new(
            tokio::spawn(client.run().instrument(span.clone())),
            tokio::spawn(bot.run().instrument(span.clone())),
            reload_tx,
            shutdown,
            span,
        ))
    }

    pub(super) fn new(
        client: JoinHandle<TeamspeakResult<()>>,
        bot: JoinHandle<()>,
        reload: mpsc::Sender<()>,
        shutdown: CancellationToken,
        span: Span,
    ) -> Self {
        Self {
            client: Some(client),
            bot: Some(bot),
            bot_ended: None,
            outcome: None,
            leave_by: None,
            reload,
            shutdown,
            span,
        }
    }

    /// Asks the bot to read its config again. `false` when the bot is no longer running.
    pub(super) fn reload(&self) -> bool {
        match self.reload.try_send(()) {
            // A reload already waiting reads the same file, a second one adds nothing.
            Ok(()) | Err(TrySendError::Full(())) => true,
            Err(TrySendError::Closed(())) => false,
        }
    }

    /// Waits until the bot stops on its own, makes its client leave the server and tells
    /// why. Safe to drop at any `await` (`main` waits for it in `select!` with the signals)
    /// and to call again. Once it has returned, it never returns again.
    pub(super) async fn stopped(&mut self) -> anyhow::Result<()> {
        let span = self.span.clone();
        self.stopped_in_span().instrument(span).await
    }

    async fn stopped_in_span(&mut self) -> anyhow::Result<()> {
        if self.outcome.is_none() {
            let outcome = self.why_stopped().await;
            self.outcome = Some(outcome);
        }
        // Without the bot the client must not stay on the server, connected but deaf.
        self.leave().await;
        match self.outcome.take() {
            Some(outcome) => outcome,
            None => pending().await,
        }
    }

    /// Tells the client to leave and waits for both tasks, see `leave`.
    /// Why the bot stopped on its own, when `stopped` has not told it, goes to the log.
    pub(super) async fn stop(mut self) {
        let span = self.span.clone();
        async move {
            if let Some(Err(err)) = self.outcome.take() {
                warn!("stopped on its own: {err:#}");
            }
            self.leave().await;
        }
        .instrument(span)
        .await;
    }

    async fn why_stopped(&mut self) -> anyhow::Result<()> {
        let ended = match self.bot_ended {
            Some(ended) => ended,
            None => {
                let (Some(client), Some(bot)) = (self.client.as_mut(), self.bot.as_mut()) else {
                    // Both were taken by `leave` after the bot stopped, it does not stop again.
                    return pending().await;
                };
                let first = tokio::select! {
                    result = client => First::Client(result),
                    result = bot => First::Bot(result),
                };
                match first {
                    First::Client(result) => {
                        self.client = None;
                        return self.client_ended(result);
                    }
                    First::Bot(result) => {
                        self.bot = None;
                        result.context("the bot task")?;
                        *self.bot_ended.insert(Instant::now())
                    }
                }
            }
        };
        let Some(client) = self.client.as_mut() else {
            return pending().await;
        };
        // A failed client closes the events channel, which stops the bot too, and the bot
        // may be seen first. The client's error is the one that explains it.
        match timeout_at(ended + CLIENT_AFTER_BOT, client).await {
            Ok(result) => {
                self.client = None;
                self.client_ended(result)
            }
            // Otherwise the bot ended while the client still runs. Exiting with an error
            // lets systemd restart it.
            Err(_) => anyhow::bail!("the bot stopped while the TeamSpeak client was still running"),
        }
    }

    /// The client ends without an error only when it was told to. An end without being
    /// told is an error, so systemd restarts the bot instead of leaving it off the server.
    fn client_ended(&self, result: Result<TeamspeakResult<()>, JoinError>) -> anyhow::Result<()> {
        result.context("the TeamSpeak client task")??;
        if !self.shutdown.is_cancelled() {
            anyhow::bail!("the TeamSpeak client ended without being asked to");
        }
        Ok(())
    }

    /// Tells the client to leave the server and waits up to `LEAVE_WAIT` for it, then up to
    /// `BOT_AFTER_CLIENT` for the bot. A task that does not end by then is aborted, so it
    /// does not keep running in this process. The server drops an aborted client only after
    /// its own timeout. Safe to drop and call again, the wait for the client keeps its end.
    async fn leave(&mut self) {
        self.shutdown.cancel();
        if let Some(client) = self.client.as_mut() {
            let leave_by = *self
                .leave_by
                .get_or_insert_with(|| Instant::now() + LEAVE_WAIT);
            match timeout_at(leave_by, &mut *client).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(err))) => warn!(
                    "client failed while leaving the server: {:#}",
                    anyhow::Error::from(err)
                ),
                Ok(Err(err)) => warn!("client task panicked while leaving the server: {err}"),
                Err(_) => {
                    warn!("client did not leave the server in {LEAVE_WAIT:?}, giving up on it");
                    client.abort();
                }
            }
            self.client = None;
        }
        if let Some(bot) = self.bot.as_mut() {
            match timeout(BOT_AFTER_CLIENT, &mut *bot).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => warn!("bot task panicked: {err}"),
                Err(_) => {
                    warn!(
                        "the bot did not end {BOT_AFTER_CLIENT:?} after its client, giving up on it"
                    );
                    bot.abort();
                }
            }
            self.bot = None;
        }
    }
}

/// Hands the running config of a bot and every change of it on to `fleet`, see
/// `Plan::fleet_config`. Ends with the bot.
pub(super) async fn forward(
    mut config: watch::Receiver<Arc<Config>>,
    fleet: watch::Sender<Arc<Config>>,
) {
    loop {
        let running = Arc::clone(&config.borrow_and_update());
        fleet.send_replace(running);
        if config.changed().await.is_err() {
            return;
        }
    }
}
