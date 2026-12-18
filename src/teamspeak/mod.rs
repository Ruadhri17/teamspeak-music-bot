//! Translates server events into `TeamspeakEvent` for the rest of the bot and executes
//! `TeamspeakRequest`s on the connection.
//!
//! - `avatar`: making the avatar of `teamspeak.avatar`, uploading it and the picture of the
//!   song over it
//! - `connect`: building the connection from the config
//! - `event`: `TeamspeakEvent` (chat) and `ClientEvent` (channel, connecting, heard streams),
//!   and translation from tsclientlib events
//! - `frames`: which frame goes out next, the start buffer and the ends of streams
//! - `metrics`: the audio statistics summed up every `logging.metrics_interval`
//! - `home`: the home channel and the decision for `!summon`
//! - `request`: `TeamspeakRequest` and executing it on the connection
//! - `error`: `TeamspeakError` for the whole module

mod avatar;
mod connect;
mod error;
mod event;
mod frames;
mod home;
mod metrics;
mod missing_permission;
mod request;
#[cfg(test)]
mod tests;

pub use avatar::{Avatar, load_image, make_avatar};
pub use error::{TeamspeakError, TeamspeakResult};
pub use event::{Author, ClientEvent, CurrentChannel, ReplyTo, TeamspeakEvent};
pub use request::{TeamspeakRequest, relayed};

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use futures::{StreamExt, future};
use tokio::{
    sync::{
        mpsc::{self, error::TrySendError},
        watch,
    },
    time::{self, Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use tsclientlib::{
    ChannelId, ClientId, ClientType, CommandError, Connection, DisconnectOptions, InMessage,
    Invoker, MessageHandle, OutCommandExt, Reason, StreamItem, data,
    events::{Event, PropertyId},
};
use tsproto_packets::packets::{AudioData, CodecType, OutAudio};

use avatar::AvatarState;
use frames::{Frames, Streams};
use home::ChannelInfo;
use metrics::AudioMetrics;
use missing_permission::{Missing, Numbering};
use request::WaitingSummons;

use crate::{
    audio::{self, FRAME_DURATION, Frame, Output},
    chat,
    config::{BotNumber, Config, Destination, GroupRef, PermissionsConfig, Volume},
    permissions::{self, Group},
    roster::{self, Roster, Seen},
    secrets::{TeamspeakSecrets, identity},
};

/// How late a tick may be before the 20 ms grid starts over instead of making up for it.
const RESYNC_AFTER: Duration = Duration::from_millis(200);
/// The first wait before connecting again to a server that could not be reached, see
/// `Client::retry_later`. It doubles with each attempt, up to `RETRY_WAIT_MAX`.
const RETRY_WAIT_MIN: Duration = Duration::from_secs(10);
const RETRY_WAIT_MAX: Duration = Duration::from_secs(120);

/// The wait before attempt `retries + 1`.
fn retry_wait(retries: u32) -> Duration {
    RETRY_WAIT_MIN
        .saturating_mul(2_u32.saturating_pow(retries))
        .min(RETRY_WAIT_MAX)
}

/// The server did not answer at any of its addresses, or its name gave none. Every failed
/// step of the name lookup ends as an empty `ConnectFailed` in tsclientlib, only an
/// address that cannot be read (a wrong port, an invalid IP) comes as `ResolveAddress`,
/// and that never gets better. A refusal by the server comes as `ConnectTs`, tsclientlib
/// stops at it.
fn is_unreachable(err: &tsclientlib::Error) -> bool {
    matches!(err, tsclientlib::Error::ConnectFailed { .. })
}

/// Why the server could not be reached, for the log. A name that gave no address shows
/// as an empty list in tsclientlib's own message.
fn unreachable_reason(err: &tsclientlib::Error) -> String {
    match err {
        tsclientlib::Error::ConnectFailed { address, errors } if errors.is_empty() => {
            format!(
                "{address:?} gave no address to connect to, check teamspeak.address and the DNS"
            )
        }
        _ => err.to_string(),
    }
}

/// What the client sends right now. Set by the player, read every tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioControl {
    /// The lowest stream ID that still plays. Frames with a lower ID belong to stopped
    /// tracks and are dropped instead of sent.
    pub min_stream_id: u64,
    /// Streams above `min_stream_id` that are dropped too, in order: songs removed from the
    /// queue while decoded ahead, the end of the song before them still plays. An `Arc`, so
    /// the copy the client takes every tick does not allocate.
    skipped: Arc<[u64]>,
    /// While `true`, no frames are sent and they wait in the channel.
    pub paused: bool,
    /// Applied right before encoding, so a change is heard in the next frame.
    pub volume: Volume,
}

impl Default for AudioControl {
    fn default() -> Self {
        Self {
            min_stream_id: 0,
            skipped: Arc::default(),
            paused: false,
            volume: Volume::FULL,
        }
    }
}

impl AudioControl {
    /// Drops the frames of `stream` as well, the streams around it play on.
    pub fn skip(&mut self, stream: u64) {
        if let Err(at) = self.skipped.binary_search(&stream) {
            let mut skipped = self.skipped.to_vec();
            skipped.insert(at, stream);
            self.skipped = skipped.into();
        }
    }

    /// Streams below `stream` stop, their frames are dropped.
    pub fn keep_from(&mut self, stream: u64) {
        self.min_stream_id = stream;
        self.forget_skipped(stream);
    }

    /// Forgets the skipped streams below `stream`: their frames went by already, or
    /// `min_stream_id` drops them.
    pub fn forget_skipped(&mut self, stream: u64) {
        let gone = self.skipped.partition_point(|&id| id < stream);
        if gone > 0 {
            self.skipped = self.skipped[gone..].into();
        }
    }

    /// The streams whose frames still go out.
    fn streams(&self) -> Streams<'_> {
        Streams {
            min: self.min_stream_id,
            skipped: &self.skipped,
        }
    }
}

#[cfg(test)]
impl AudioControl {
    pub(crate) fn skipped(&self) -> &[u64] {
        &self.skipped
    }
}

/// How far the stream heard last has played, in frames sent, for `!current`. Only
/// sent frames count: a pause or a reconnect holds it, and a stream still gathering its
/// start buffer has not begun.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    pub stream: u64,
    pub frames: u64,
}

impl Heard {
    /// How long `stream` has played, zero when another stream was heard last.
    pub fn played(self, stream: u64) -> Duration {
        if self.stream == stream {
            FRAME_DURATION.saturating_mul(u32::try_from(self.frames).unwrap_or(u32::MAX))
        } else {
            Duration::ZERO
        }
    }
}

pub struct Client {
    connection: Connection,
    /// Chat messages to the rest of the bot.
    events: mpsc::Sender<TeamspeakEvent>,
    /// The bot's channel, connecting and the heard streams, in order, never waiting.
    client_events: mpsc::UnboundedSender<ClientEvent>,
    /// The bot's channel as last sent, so only changes go out. `None` while reconnecting.
    last_channel: Option<CurrentChannel>,
    /// From the rest of the bot.
    requests: mpsc::Receiver<TeamspeakRequest>,
    /// PCM frames from the audio thread, one encoded and sent per tick.
    frames: Frames,
    metrics: AudioMetrics,
    metrics_interval: Duration,
    control: watch::Receiver<AudioControl>,
    /// Volume and Opus for the frame that goes out.
    output: Output,
    /// A frame went out since the last end-of-speech packet.
    talking: bool,
    /// Where an identity upgraded by tsclientlib is saved.
    identity_path: PathBuf,
    /// The running config, a reload sends a new one.
    config: watch::Receiver<Arc<Config>>,
    /// The config the client last applied, to see what a reload changed. Read for
    /// `teamspeak.home_channel`, the description, the permissions and the disconnect message.
    applied: Arc<Config>,
    /// Known once connected, forgotten on a reconnect.
    home: Option<ChannelId>,
    /// The last home, kept across reconnects for a configured home that is not on the
    /// server, see `find_home`.
    last_home: Option<ChannelId>,
    /// The warning about group names that cannot work was logged.
    warned_group_names: bool,
    /// Why the server removed the bot, e.g. `kicked by Admin`, for the error when the
    /// connection ends.
    left: Option<String>,
    /// Commands waiting for the server's answer, with a label for the log.
    sent: HashMap<MessageHandle, request::Sent>,
    /// When to connect again after the server could not be reached, see `retry_later`.
    retry_at: Option<Instant>,
    /// Attempts since the bot was last on the server, for the wait before the next one.
    retries: u32,
    /// tsclientlib reconnects: it joins the channel the bot was in, not the home one. It
    /// keeps every move of the bot in its options, so `connect_again` leaves this set too.
    rejoining: bool,
    /// Done once the home channel is known, see `execute`.
    waiting_summons: WaitingSummons,
    /// Where the bots of the fleet are, this one tells where it is.
    roster: Roster,
    number: BotNumber,
    avatar: AvatarState,
    shutdown: CancellationToken,
}

/// The client's ends of the channels to the rest of the bot.
pub struct ClientChannels {
    /// Chat messages to the bot.
    pub events: mpsc::Sender<TeamspeakEvent>,
    /// The bot's channel, connecting and the heard streams.
    pub client_events: mpsc::UnboundedSender<ClientEvent>,
    /// What the bot wants done on the server.
    pub requests: mpsc::Receiver<TeamspeakRequest>,
    /// PCM frames from the audio thread.
    pub frames: mpsc::Receiver<Frame>,
    /// Volume, pause and the streams to drop, set by the player.
    pub control: watch::Receiver<AudioControl>,
    /// How far the heard stream has played, for the bot.
    pub heard: watch::Sender<Heard>,
    /// The running config, replaced by a reload.
    pub config: watch::Receiver<Arc<Config>>,
    /// The bots of the fleet, and which one this is.
    pub roster: Roster,
    pub number: BotNumber,
}

impl Client {
    /// Loads the identity (or creates it on the first start) and starts connecting.
    /// The settings come from the running config in `ClientChannels::config`.
    /// `identity_path` is the file of the identity of the bot, created when missing.
    pub fn new(
        secrets: &TeamspeakSecrets,
        identity_path: PathBuf,
        ClientChannels {
            events,
            client_events,
            requests,
            frames,
            control,
            heard,
            config: running,
            roster,
            number,
        }: ClientChannels,
        shutdown: CancellationToken,
    ) -> TeamspeakResult<Self> {
        let applied = Arc::clone(&running.borrow());
        let config = &*applied;
        let identity = identity::load_or_create(&identity_path)?;
        Ok(Self {
            connection: connect::connect(&config.teamspeak, secrets, identity)?,
            events,
            client_events,
            last_channel: None,
            requests,
            frames: Frames::new(frames, audio::frames_in(config.audio.start_buffer), heard),
            metrics: AudioMetrics::default(),
            metrics_interval: config.logging.metrics_interval,
            control,
            output: Output::new(config.audio.bitrate, config.audio.complexity)
                .map_err(TeamspeakError::Encoder)?,
            talking: false,
            identity_path,
            applied,
            config: running,
            home: None,
            last_home: None,
            warned_group_names: false,
            sent: HashMap::new(),
            left: None,
            retry_at: None,
            retries: 0,
            rejoining: false,
            waiting_summons: WaitingSummons::default(),
            roster,
            number,
            avatar: AvatarState::default(),
            shutdown,
        })
    }

    /// Runs until `shutdown` is cancelled or the connection ends.
    /// tsclientlib sends outgoing commands only while `events()` is polled,
    /// so no branch may block for long.
    pub async fn run(mut self) -> TeamspeakResult<()> {
        let mut ticker = tokio::time::interval(FRAME_DURATION);
        // Keeps the 20 ms grid: a late tick is made up by sending the missed frames at once.
        // `Delay` would start a new grid from each late tick, so every hiccup would send
        // a bit less audio than real time and the listeners' buffers would slowly run dry.
        ticker.set_missed_tick_behavior(MissedTickBehavior::Burst);
        let mut metrics = tokio::time::interval_at(
            Instant::now() + self.metrics_interval,
            self.metrics_interval,
        );
        self.load_avatar();

        loop {
            tokio::select! {
                // The `async` block keeps the temporary stream alive while `next()` waits.
                // A connection that could not reach the server is done, it is not polled.
                item = async { self.connection.events().next().await },
                    if self.retry_at.is_none() => match item {
                    Some(Ok(item)) => self.handle_item(item),
                    Some(Err(source)) if is_unreachable(&source) => self.retry_later(&source),
                    Some(Err(source)) => return Err(TeamspeakError::Connection(source.into())),
                    // Only `shutdown` ends the bot normally, after an error the fleet starts it again.
                    None => return Err(TeamspeakError::Closed(self.left.take().unwrap_or_else(
                        || "no reason given".to_owned(),
                    ))),
                },
                () = async { time::sleep_until(self.retry_at.unwrap_or_else(Instant::now)).await },
                    if self.retry_at.is_some() => self.connect_again()?,
                // Only logged, a broken connection is reported by the `events()` branch.
                Some(request) = self.requests.recv() => self.execute(request),
                // `Err` only once the bot is gone, during shutdown.
                Ok(()) = self.config.changed() => self.reconfigure(),
                done = self.avatar.next_done() => self.avatar_done(done),
                scheduled = ticker.tick() => {
                    let late = Instant::now().saturating_duration_since(scheduled);
                    self.metrics.tick(late);
                    if late > RESYNC_AFTER {
                        // After a long stall (a suspended host, an overloaded VPS) making up
                        // for it would send seconds of audio at once, so the grid starts over.
                        warn!("the audio clock was {late:?} late, starting it over");
                        self.metrics.resync();
                        ticker.reset();
                    }
                    self.send_frame();
                }
                _ = metrics.tick() => {
                    match self.metrics.report(tracing::enabled!(tracing::Level::DEBUG)) {
                        Some(report) if report.trouble => warn!("{}", report.line),
                        Some(report) => debug!("{}", report.line),
                        None => {}
                    }
                }
                _ = self.shutdown.cancelled() => break,
            }
        }

        self.disconnect().await
    }

    /// The server could not be reached: no answer, or its name did not resolve. Tried
    /// again here, with a longer wait each time: a restart of the bot would count against
    /// its limit of restarts, which gives up within minutes while the server or the network
    /// may be down for longer. A refusal by the server (a ban, a wrong password) ends the
    /// bot, see `fleet::supervisor`.
    fn retry_later(&mut self, err: &tsclientlib::Error) {
        let wait = retry_wait(self.retries);
        self.retries = self.retries.saturating_add(1);
        warn!(
            "cannot reach the TeamSpeak server, trying again in {} s: {}",
            wait.as_secs(),
            unreachable_reason(err)
        );
        self.retry_at = Some(Instant::now() + wait);
        self.connection_lost();
    }

    /// The bot is off the server for a while: the home, the channel and the commands of the
    /// old connection are forgotten, and the fleet learns it is gone.
    fn connection_lost(&mut self) {
        self.home = None;
        // After the reconnect the channel is sent again, even if it is the same.
        self.last_channel = None;
        // Commands of the old connection get no answer.
        self.sent.clear();
        self.roster.seen(self.number, None);
        self.avatar.connection_lost();
        // The voice stream ends with the connection, its end cannot be sent over a lost
        // connection. After the reconnect a new stream starts.
        if self.talking {
            self.speech_ended();
        }
    }

    /// A new connection with the options of the last one, its identity, nickname and last
    /// channel too.
    fn connect_again(&mut self) -> TeamspeakResult<()> {
        self.retry_at = None;
        self.connection = self
            .connection
            .get_options()
            .clone()
            .connect()
            .map_err(|source| TeamspeakError::Connect(source.into()))?;
        Ok(())
    }

    fn handle_item(&mut self, item: StreamItem) {
        match item {
            StreamItem::BookEvents(events) => {
                self.forward_events(events);
                self.report_channel();
            }
            // The channel tree is complete only after this, earlier book events have a part of it.
            StreamItem::MessageEvent(InMessage::ChannelListFinished(_)) => {
                self.retries = 0;
                self.on_connected();
                self.report_channel();
                self.report_connected();
                self.summon_waiting();
            }
            StreamItem::IdentityLevelIncreased => self.save_identity(),
            StreamItem::MessageResult(handle, result) => self.command_done(handle, result),
            StreamItem::FileUpload(id, open) => self.avatar_upload_open(id, open),
            StreamItem::FiletransferFailed(id, err) => self.avatar_upload_failed(id, &err),
            // tsclientlib reconnects on its own, the setup runs again after that.
            StreamItem::DisconnectedTemporarily(reason) => {
                warn!("disconnected from the server ({reason:?}), reconnecting");
                self.rejoining = true;
                self.connection_lost();
            }
            _ => {}
        }
    }

    fn track(&mut self, sent: Option<request::Sent>) {
        if let Some(sent) = sent {
            self.sent.insert(sent.handle, sent);
        }
    }

    /// A refusal usually means the server permissions of the bot need fixing. Who asked for
    /// the command on the chat is told too.
    fn command_done(&mut self, handle: MessageHandle, result: Result<(), CommandError>) {
        let sent = self.sent.remove(&handle);
        let Err(err) = result else {
            return;
        };
        self.avatar_refused(handle);
        let label = sent.as_ref().map_or("a command", |sent| sent.label);
        match err.missing_permission {
            Some(permission) => {
                let numbering = self
                    .connection
                    .get_state()
                    .ok()
                    .and_then(|state| Numbering::of(&state.server.version));
                let missing = Missing::new(permission.0, numbering);
                warn!(
                    "the server refused {label}: {err}, missing permission {missing}, \
                     check the server groups of the bot"
                )
            }
            None => warn!("the server refused {label}: {err}"),
        }
        if let Some((to, text)) = sent.and_then(|sent| sent.refused) {
            self.execute(TeamspeakRequest::SendMessage {
                to,
                text: text.to_owned(),
            });
        }
    }

    /// Runs once the channel list is complete: finds the home channel, subscribes to all
    /// channels, sets the description and the avatar.
    fn on_connected(&mut self) {
        let rejoined = std::mem::take(&mut self.rejoining);
        let Ok(state) = self.connection.get_state() else {
            return;
        };
        let bot = state.clients.get(&state.own_client);
        let current = bot.map(|bot| bot.channel);
        let renamed = bot.is_some_and(|bot| bot.name != self.applied.teamspeak.nickname);

        let Some(home) = self.find_home() else {
            return;
        };
        let (wanted, which) = if rejoined {
            let path = self.connection.get_options().get_channel();
            (
                path.and_then(home::rejoined).map(ChannelId),
                "the channel it was in before the reconnect",
            )
        } else {
            (Some(home), "teamspeak.home_channel")
        };
        // The server puts the bot in the default channel when it cannot join the one asked for.
        if let Some(wanted) = wanted
            && current.is_some_and(|channel| channel != wanted)
        {
            warn!("the bot is not in {which}, check its password and join permissions");
        }
        self.home = Some(home);
        self.last_home = Some(home);

        // Shows whether the server group meant for the bot was kept after a restart.
        if let Some(bot) = bot {
            let groups: Vec<String> = bot
                .server_groups
                .iter()
                .map(|id| match state.server_groups.get(id) {
                    Some(group) if group.is_permanent => format!("{} ({})", group.name, id.0),
                    Some(group) => format!("{} ({}, not saved)", group.name, id.0),
                    None => format!("({})", id.0),
                })
                .collect();
            info!(
                "bot database ID {}, server groups: {}",
                bot.database_id.0,
                groups.join(", ")
            );
        }

        // Clients in other channels are only visible in subscribed channels, `!summon`
        // needs the sender's channel. tsclientlib subscribes new channels on its own after this.
        let subscribe = state.server.set_subscribed(true);
        match subscribe.send_with_result(&mut self.connection) {
            Ok(handle) => self.track(Some(request::Sent::new(
                handle,
                "subscribing to all channels",
            ))),
            Err(err) => warn!("could not subscribe to all channels: {err}"),
        }

        // The same requests as an event's `description` and `nickname`, so they behave alike.
        // After a reconnect they set the values of the running config again: tsclientlib
        // reconnects with the last nickname, which an event may have changed, and the
        // server renames a bot whose nickname is taken meanwhile.
        let description = self.applied.teamspeak.description.clone();
        self.execute(TeamspeakRequest::SetDescription(description));
        if renamed {
            let nickname = self.applied.teamspeak.nickname.clone();
            self.execute(TeamspeakRequest::SetNickname(nickname));
        }
        self.sync_avatar();
    }

    /// The home channel of the running config on the server. When it is not there, the last
    /// home while it still is (a reloaded typo must not move it at the next reconnect), else
    /// the current channel. `None` while the bot is not in the state yet.
    fn find_home(&self) -> Option<ChannelId> {
        let home = match self.configured_home() {
            Some(home) => home,
            None => {
                let state = self.connection.get_state().ok()?;
                match self
                    .last_home
                    .filter(|last| state.channels.contains_key(last))
                {
                    Some(last) => {
                        warn!(
                            "teamspeak.home_channel not found on the server, the home stays where it was"
                        );
                        last
                    }
                    None => {
                        warn!(
                            "teamspeak.home_channel not found on the server, the current channel is home"
                        );
                        state.clients.get(&state.own_client)?.channel
                    }
                }
            }
        };
        self.log_home(home);
        Some(home)
    }

    /// The home channel of the running config, when it is on the server.
    fn configured_home(&self) -> Option<ChannelId> {
        let state = self.connection.get_state().ok()?;
        let channels = channel_infos(state);
        home::resolve(self.applied.teamspeak.home_channel.as_ref(), &channels).map(ChannelId)
    }

    /// Names the home channel in the log, by its name when the bot knows it.
    fn log_home(&self, home: ChannelId) {
        let state = self.connection.get_state().ok();
        let channel = state.and_then(|state| state.channels.get(&home));
        let name = channel.map_or("", |channel| channel.name.as_str());
        info!("home channel: {name} ({})", home.0);
    }

    /// A reloaded config: tells the server and the encoder what changed for them.
    /// The rest is read where it is used. While reconnecting, the setup after it sends the
    /// nickname, the description and the home channel anyway.
    fn reconfigure(&mut self) {
        let new = Arc::clone(&self.config.borrow_and_update());
        let old = std::mem::replace(&mut self.applied, Arc::clone(&new));
        let (was, now) = (&old.teamspeak, &new.teamspeak);
        if self.home.is_some() {
            if now.nickname != was.nickname {
                self.execute(TeamspeakRequest::SetNickname(now.nickname.clone()));
            }
            if now.description != was.description {
                self.execute(TeamspeakRequest::SetDescription(now.description.clone()));
            }
            // A reloaded home that is not on the server (a typo, a deleted channel) keeps the
            // old one: the current channel could be any channel the bot was summoned to, and
            // it would never go back home from there.
            if now.home_channel != was.home_channel {
                match self.configured_home() {
                    Some(home) => {
                        self.log_home(home);
                        self.home = Some(home);
                        self.last_home = Some(home);
                        self.report_channel();
                    }
                    None => warn!(
                        "teamspeak.home_channel not found on the server, the home stays where it was"
                    ),
                }
            }
        }
        let (was, now) = (&old.audio, &new.audio);
        if (now.bitrate, now.complexity) != (was.bitrate, was.complexity)
            && let Err(err) = self.output.configure(now.bitrate, now.complexity)
        {
            warn!("the Opus encoder did not take the new settings: {err}");
        }
        if new.permissions != old.permissions {
            // Checked again with the next message.
            self.warned_group_names = false;
        }
    }

    /// Only logged on failure, a broken connection is reported by the `events()` branch.
    fn execute(&mut self, request: TeamspeakRequest) {
        // Another bot sent the summon to a bot that joins the server, and told the sender
        // it comes: it comes once it is there.
        let relayed_summon = matches!(request, TeamspeakRequest::Summon { relayed: true, .. });
        if relayed_summon && self.home.is_none() {
            debug!("!summon before the home channel is known, done once it is");
            self.waiting_summons.push(Instant::now(), request);
            return;
        }
        let Some(request) = self.avatar.take(request) else {
            self.sync_avatar();
            return;
        };
        let request = self.check_relayed(request);
        match request::execute(&mut self.connection, self.home, request) {
            Ok(sent) => self.track(sent),
            Err(err) => warn!("{:#}", anyhow::Error::from(err)),
        }
    }

    /// The summons passed on while the bot joined, see `WaitingSummons::take`.
    fn summon_waiting(&mut self) {
        if self.home.is_none() {
            return;
        }
        for request in self.waiting_summons.take(Instant::now()) {
            self.execute(request);
        }
    }

    /// A `!summon` another bot passed on: the sender's role comes from the permissions of
    /// this bot, not of the bot they wrote to.
    fn check_relayed(&self, request: TeamspeakRequest) -> TeamspeakRequest {
        let TeamspeakRequest::Summon {
            sender_id,
            reply_to,
            relayed: true,
            ..
        } = request
        else {
            return request;
        };
        let Ok(state) = self.connection.get_state() else {
            return request;
        };
        // `summon` tells the sender it cannot see them.
        let Some(client) = state.clients.get(&ClientId(sender_id)) else {
            return request;
        };
        let role = permissions::role(&self.applied.permissions, &groups(state, client));
        relayed(role, sender_id, reply_to)
    }

    /// Never waits for the bot: while a branch of `run` waits, no audio frame goes out,
    /// so a stuck bot would also stop the sound. A full channel drops the event instead.
    fn forward_events(&mut self, events: Vec<tsclientlib::events::Event>) {
        let Ok(state) = self.connection.get_state() else {
            // Happens when the server shuts down: tsclientlib drops the old state and then
            // hands over the last events of that connection.
            debug!("received events without a connection state, skipped");
            return;
        };
        let bot_id = state.own_client;

        for event in &events {
            if let Event::PropertyRemoved {
                id: PropertyId::Client(id),
                invoker,
                extra,
                ..
            } = event
                && *id == bot_id
            {
                self.left = Some(leave_reason(extra.reason, invoker.as_ref()));
            }
            let translated = event::translate(event, bot_id, |invoker| {
                author(state, &self.applied.permissions, invoker)
            });
            let Some(event) = translated else {
                continue;
            };
            if !self.warned_group_names {
                self.warned_group_names = true;
                warn_unseen_group_names(state, &self.applied.permissions);
            }
            match self.events.try_send(event) {
                Ok(()) => {}
                // Without the event, a chat message may carry anything users wrote.
                Err(TrySendError::Full(_)) => {
                    warn!("the bot is not keeping up, an event from the server was dropped")
                }
                // The receiver is gone, which only happens during shutdown.
                Err(TrySendError::Closed(_)) => {}
            }
        }
    }

    /// The bot's channel as it is now: the bot moved, or someone came or left. Waits for
    /// the home channel, `at_home` needs it. The fleet learns where the bot is, and a bot
    /// that came to a channel with another bot of the fleet in it goes home.
    fn report_channel(&mut self) {
        let Some(home) = self.home else {
            return;
        };
        let Ok(state) = self.connection.get_state() else {
            return;
        };
        let Some(current) = current_channel(state, home) else {
            return;
        };
        self.roster.seen(self.number, seen(state, home));
        if self.last_channel == Some(current) {
            return;
        }
        let moved = self.last_channel.is_none_or(|last| last.id != current.id);
        self.last_channel = Some(current);
        self.send_client_event(ClientEvent::Channel(current));
        if moved {
            self.leave_if_taken();
        }
    }

    /// Two bots of the fleet in one channel would play over each other: the one that came
    /// later says so and goes home.
    fn leave_if_taken(&mut self) {
        let (other, name) = {
            let members = self.roster.members();
            let Some(other) = roster::came_before(&members, self.number) else {
                return;
            };
            (
                other,
                chat::escape(&roster::name(&members, other)).into_owned(),
            )
        };
        let channel = self.last_channel.map_or(0, |channel| channel.id);
        info!("{other} is in channel {channel} already, going home");
        self.execute(TeamspeakRequest::SendMessage {
            to: ReplyTo::Channel,
            text: format!("{name} is already in this channel, I am going home"),
        });
        self.execute(TeamspeakRequest::Move(Destination::Home));
    }

    /// The connection is ready, for `on_connect`. Only once the home channel is known,
    /// like `report_channel`.
    fn report_connected(&mut self) {
        if self.home.is_none() {
            return;
        }
        self.send_client_event(ClientEvent::Connected);
    }

    /// Never waits and never fails while the bot runs. `Err` means the bot is gone, which
    /// only happens during shutdown.
    fn send_client_event(&self, event: ClientEvent) {
        let _ = self.client_events.send(event);
    }

    /// Saves the identity after tsclientlib raised its level for the server.
    /// Only logged on failure, the connection works anyway, the next start computes it again.
    fn save_identity(&self) {
        if let Some(identity) = self.connection.get_options().get_identity()
            && let Err(err) = identity::save(&self.identity_path, identity)
        {
            warn!("{:#}", anyhow::Error::from(err));
        }
    }

    /// Sends one frame, called every `FRAME_DURATION`.
    fn send_frame(&mut self) {
        let control = self.control.borrow().clone();
        // While tsclientlib reconnects, frames wait like during a pause, `send_audio` would
        // fail for every one of them.
        if control.paused || self.home.is_none() {
            self.frames.hold(control.streams());
            self.end_speech();
        } else {
            match self.frames.next(control.streams(), self.talking) {
                Some(mut pcm) => {
                    let started = std::time::Instant::now();
                    let encoded = self.output.encode(&mut pcm, control.volume);
                    self.metrics.sent(started.elapsed());
                    match encoded {
                        Ok(data) => {
                            send_audio(&mut self.connection, data);
                            self.talking = true;
                        }
                        // One lost frame is a short gap, listeners conceal it.
                        Err(err) => warn!("Opus could not encode a frame: {err}"),
                    }
                }
                None => {
                    if self.talking && self.frames.mid_stream(control.streams()) {
                        self.metrics.underrun();
                    }
                    self.end_speech();
                }
            }
        }
        for stream in self.frames.take_ended() {
            self.send_client_event(ClientEvent::Heard(stream));
        }
    }

    /// Sends the end-of-speech packet once after the last frame.
    /// Without it, the listeners' decoders conceal the missing packets and produce artifacts.
    fn end_speech(&mut self) {
        if self.talking {
            // An empty packet ends the voice stream (tsclientlib docs of `send_audio`).
            send_audio(&mut self.connection, &[]);
            self.speech_ended();
        }
    }

    /// The voice stream is over. The next frame starts a new one with a fresh encoder, as
    /// the listeners start a fresh decoder for it.
    fn speech_ended(&mut self) {
        self.talking = false;
        if let Err(err) = self.output.reset() {
            warn!("Opus encoder could not be reset: {err}");
        }
    }

    /// Disconnects cleanly, so the server does not wait for a timeout.
    async fn disconnect(mut self) -> TeamspeakResult<()> {
        self.roster.seen(self.number, None);
        // Not on the server, and the connection is done.
        if self.retry_at.is_some() {
            return Ok(());
        }
        let mut options = DisconnectOptions::new();
        if let Some(message) = &self.applied.events.on_disconnect.message {
            // tsclientlib sends the message only together with a reason.
            options = options
                .reason(Reason::Clientdisconnect)
                .message(message.as_str());
        }
        self.connection
            .disconnect(options)
            .map_err(|source| TeamspeakError::Request(source.into()))?;
        // Polls until the server confirms, the disconnect is sent only while polling.
        self.connection
            .events()
            .for_each(|_| future::ready(()))
            .await;
        Ok(())
    }
}

/// One Opus packet, or an empty one that ends the voice stream. Only logged on failure,
/// a broken connection is reported by the `events()` branch of `run`.
fn send_audio(connection: &mut Connection, data: &[u8]) {
    let packet = OutAudio::new(&AudioData::C2S {
        id: 0,
        codec: CodecType::OpusMusic,
        data,
    });
    if let Err(err) = connection.send_audio(packet) {
        warn!("audio could not be sent: {err}");
    }
}

/// The role and channel of a message's author, from what the bot sees right now.
/// An author the bot cannot see gets no groups and counts as outside its channel.
fn author(state: &data::Connection, config: &PermissionsConfig, invoker: &Invoker) -> Author {
    let client = state.clients.get(&invoker.id);
    let bot_channel = state.clients.get(&state.own_client).map(|bot| bot.channel);
    let groups = client
        .map(|client| groups(state, client))
        .unwrap_or_default();
    Author {
        id: invoker.id.0,
        uid: sender_uid(invoker),
        name: invoker.name.clone(),
        role: permissions::role(config, &groups),
        fleet_admin: permissions::is_fleet_admin(config, &groups),
        in_bot_channel: in_bot_channel(client.map(|client| client.channel), bot_channel),
        channel: client.map(|client| client.channel.0),
    }
}

/// The server groups of `client`, with their names when the bot can see them.
fn groups<'a>(state: &'a data::Connection, client: &data::Client) -> Vec<Group<'a>> {
    client
        .server_groups
        .iter()
        .map(|id| Group {
            id: id.0,
            name: state.server_groups.get(id).map(|group| group.name.as_str()),
        })
        .collect()
}

/// The identity of the client that sent a message, as TeamSpeak shows it, `None` when the
/// server did not send it.
fn sender_uid(invoker: &Invoker) -> Option<String> {
    invoker.uid.as_deref().map(ToString::to_string)
}

/// An author the bot cannot see, or a bot not in a channel yet, is not in its channel.
fn in_bot_channel(author: Option<ChannelId>, bot: Option<ChannelId>) -> bool {
    author.is_some_and(|channel| Some(channel) == bot)
}

/// Group names in `[permissions]` match only groups the bot can see. Checked at the first
/// message, the server sends its group list after the channel list.
fn warn_unseen_group_names(state: &data::Connection, config: &PermissionsConfig) {
    let unseen: Vec<&str> = config
        .admin_groups
        .iter()
        .chain(&config.blocked_groups)
        .filter_map(|group| match group {
            GroupRef::Name(name) => Some(name.as_str()),
            GroupRef::Id(_) => None,
        })
        .filter(|name| {
            !state
                .server_groups
                .values()
                .any(|group| permissions::same_name(&group.name, name))
        })
        .collect();
    if unseen.is_empty() {
        return;
    }
    if state.server_groups.is_empty() {
        warn!(
            "the bot cannot see the server groups, only group IDs in [permissions] work \
             (needs b_virtualserver_servergroup_list)"
        );
    } else {
        warn!(
            "[permissions] names server groups that do not exist: {}",
            unseen.join(", ")
        );
    }
}

/// Where the bot is and how many people are with it. Server query clients are not people.
/// `None` while the bot itself is not in the state yet.
fn current_channel(state: &data::Connection, home: ChannelId) -> Option<CurrentChannel> {
    let channel = state.clients.get(&state.own_client)?.channel;
    let clients = state
        .clients
        .values()
        .map(|client| (client.id, client.channel, client.client_type));
    Some(CurrentChannel {
        id: channel.0,
        at_home: channel == home,
        others: others(state.own_client, channel, clients),
    })
}

/// Where the bot is, for the other bots of the fleet. `None` while the bot itself is not in
/// the state yet.
fn seen(state: &data::Connection, home: ChannelId) -> Option<Seen> {
    let bot = state.clients.get(&state.own_client)?;
    let channel_name = state
        .channels
        .get(&bot.channel)
        .map(|channel| channel.name.clone())
        .unwrap_or_default();
    Some(Seen {
        nickname: bot.name.clone(),
        channel: bot.channel.0,
        channel_name,
        home: home.0,
    })
}

/// The people in `channel` besides the bot `own`. ServerQuery clients are not people, a
/// channel with only them counts as empty.
fn others(
    own: ClientId,
    channel: ChannelId,
    clients: impl IntoIterator<Item = (ClientId, ChannelId, ClientType)>,
) -> usize {
    clients
        .into_iter()
        .filter(|&(id, at, kind)| id != own && at == channel && kind == ClientType::Normal)
        .count()
}

/// Every channel on the server, for finding one from the config by ID or path.
/// Borrows the names from `state`, so the list lives only as long as that borrow.
fn channel_infos(state: &data::Connection) -> Vec<ChannelInfo<'_>> {
    state
        .channels
        .values()
        .map(|channel| ChannelInfo {
            id: channel.id.0,
            // 0 for a top-level channel.
            parent: channel.parent.0,
            name: &channel.name,
            is_default: channel.is_default.unwrap_or(false),
        })
        .collect()
}

/// `kicked by Admin`, `banned by Admin`, or the reason as tsclientlib names it.
fn leave_reason(reason: Option<Reason>, invoker: Option<&Invoker>) -> String {
    let action = match reason {
        Some(Reason::KickServer) => "kicked".to_owned(),
        Some(Reason::KickServerBan) => "banned".to_owned(),
        Some(other) => format!("{other:?}"),
        None => "removed".to_owned(),
    };
    match invoker {
        Some(invoker) => format!("{action} by {}", invoker.name),
        None => action,
    }
}
