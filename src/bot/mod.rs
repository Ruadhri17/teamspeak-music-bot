//! Bot: the actor that decides. Takes events from the TeamSpeak client, runs commands on
//! the player, reacts to the channel and sends requests back to the client.
//!
//! One task for all of it, so a command, the end of a track and an event never race:
//! each runs to the end before the next one starts.
//!
//! - `mod.rs`: the actor loop, the outbox to the client and what the player reports
//! - `dispatch`: parsing a chat message, checking permissions, running the command, replies
//! - `lookups`: `!play`, resolving tracks in the background, queueing them in order
//! - `searches`: `!search` and `!pick`, the results of each sender
//! - `actions`: running the actions of events, their sounds
//! - `pictures`: the picture of the song as the avatar
//! - `settings`: `!config` and reloading the config

mod actions;
mod dispatch;
mod lookups;
mod pictures;
mod searches;
mod settings;

use std::{
    collections::{HashMap, VecDeque},
    mem,
    num::NonZeroUsize,
    sync::Arc,
};

use crate::{
    chat,
    config::{BotNumber, Config, ConfigLocation},
    events::{Events, Trigger},
    player::{Ended, Launcher, Notice, Player},
    roster::{Roster, Song},
    sources::{Found, TrackRef},
    teamspeak::{
        AudioControl, ClientEvent, CurrentChannel, Heard, ReplyTo, TeamspeakEvent, TeamspeakRequest,
    },
};
use actions::SoundLookup;
use lookups::Pending;
use pictures::PictureDone;
use searches::{Results, Running, Searched};
use settings::Reload;
use tokio::{
    sync::{Mutex, Semaphore, broadcast, mpsc, watch},
    task::{AbortHandle, Id, JoinSet},
    time::{Instant, sleep_until},
};

pub struct Bot {
    player: Player,
    /// Reactions to the bot's channel from `[events]`. Fed with the channel and whether
    /// music plays, returns the actions to run.
    events: Events,
    /// The sounds of events that are ready to play: files at once, links once found.
    sounds: HashMap<Trigger, TrackRef>,
    /// Sounds given as links, looked up once after the start and after a reload changed them.
    sound_lookups: JoinSet<SoundLookup>,
    /// The lookup of each event's current sound while it runs. A lookup that ends without
    /// being the one here belongs to a sound replaced since then.
    sound_tasks: HashMap<Trigger, AbortHandle>,
    /// The event whose sound plays now, its remaining actions wait for the end.
    waiting: Option<Trigger>,
    /// A goodbye whose sound is over while songs asked for meanwhile are still looked up.
    /// Its rest (the move home) waits for them, see `Bot::rest_or_hold`.
    held_goodbye: Option<Trigger>,
    /// The songs in the queue wait for the sound of a welcome or `on_connect` and start
    /// when it is over, also when a move cuts it short. A goodbye clears it: after a
    /// goodbye nothing starts by itself, the bot is on its way out.
    queue_waits_for_welcome: bool,
    /// Lookups started by `!play`, matched to `pending` by task ID.
    lookups: JoinSet<Result<Found, String>>,
    /// The lookups in the order of the commands, a finished one waits for those before it.
    pending: VecDeque<Pending>,
    /// The parts a long lookup has ready before it ends, by the ID of its task. Unbounded:
    /// a lookup sends a few parts and must not wait for the bot.
    early_parts: mpsc::UnboundedReceiver<(Id, Found)>,
    /// Given to every lookup of `!play`, for `early_parts`.
    early_sender: mpsc::UnboundedSender<(Id, Found)>,
    /// The results of `!search` by the identity of who asked, see `searches`.
    results: HashMap<String, Results>,
    /// The searches of `!search` that run, their results go to `results`.
    searches: JoinSet<Searched>,
    /// The search of each sender that runs, by the identity of who asked. A newer one
    /// stops it.
    running_searches: HashMap<String, Running>,
    /// This bot, for the answers and the log.
    number: BotNumber,
    /// Lets `sources.max_parallel_lookups` lookups run at once, the others wait in order.
    /// Shared by the bots of the fleet.
    lookup_slots: Arc<Semaphore>,
    /// Tells the other bots that this one changed or read again the config file.
    changes: broadcast::Sender<BotNumber>,
    /// The bots that changed or read again the config file, this one among them.
    changed: broadcast::Receiver<BotNumber>,
    /// Held while a set reads and writes the files, see `FleetLink::writes`.
    writes: Arc<Mutex<()>>,
    /// Where the bots of the fleet are, this one tells what it plays.
    roster: Roster,
    /// From the client: chat messages with commands.
    teamspeak_events: mpsc::Receiver<TeamspeakEvent>,
    /// From the client: the bot's channel, connecting and the heard streams, in order.
    client_events: mpsc::UnboundedReceiver<ClientEvent>,
    /// To the client: chat messages, moving the bot and the like.
    teamspeak_requests: mpsc::Sender<TeamspeakRequest>,
    /// How far the client has sent the heard stream, for `!current`.
    heard: watch::Receiver<Heard>,
    /// Requests collected while one event is handled, sent in order after it.
    outbox: Vec<TeamspeakRequest>,
    /// The running config, `!config reload` and SIGHUP replace it. The TeamSpeak
    /// client, the audio launcher and the log follow it through their receivers, the
    /// player and the events get the new values from `apply_config`.
    config: watch::Sender<Arc<Config>>,
    /// Where `reload` reads the config from.
    location: ConfigLocation,
    /// SIGHUP, forwarded by `main`.
    reload_requests: mpsc::Receiver<()>,
    /// Reloads of the config being read and checked, see `start_reload`.
    reloads: JoinSet<Reload>,
    /// The picture of the song being made, at most one, see `pictures`.
    pictures: JoinSet<PictureDone>,
    /// The client was asked to show the picture of a song, or will be once it is made.
    picture_shown: bool,
}

/// What the bots of a fleet share, and which bot this is.
#[derive(Clone)]
pub struct FleetLink {
    pub number: BotNumber,
    /// See `sources.max_parallel_lookups`, the lookups run on this machine.
    pub lookup_slots: Arc<Semaphore>,
    /// A bot that changed or read again the config file sends its number, the others read
    /// it again too.
    pub changes: broadcast::Sender<BotNumber>,
    /// One `!config set` at a time in the fleet, two at once could each undo the other.
    pub writes: Arc<Mutex<()>>,
    /// Where the bots are and what they play, see `roster`.
    pub roster: Roster,
}

impl FleetLink {
    /// The link of `bot1` to a new fleet. The lookups run on this machine, so
    /// `max_parallel_lookups` holds for all bots together.
    pub fn new(max_parallel_lookups: NonZeroUsize) -> Self {
        Self {
            number: BotNumber::FIRST,
            lookup_slots: Arc::new(Semaphore::new(max_parallel_lookups.get())),
            changes: broadcast::channel(CHANGES).0,
            writes: Arc::new(Mutex::new(())),
            roster: Roster::default(),
        }
    }
}

/// How many changes of the config file a bot may miss before it reads the file once for
/// all of them, see `FleetLink::changes`.
const CHANGES: usize = 16;

/// The bot's ends of the channels to the client and to `main`.
pub struct BotChannels {
    /// Chat messages from the client.
    pub teamspeak_events: mpsc::Receiver<TeamspeakEvent>,
    /// The bot's channel, connecting and the heard streams, from the client.
    pub client_events: mpsc::UnboundedReceiver<ClientEvent>,
    /// What the bot wants done on the server.
    pub teamspeak_requests: mpsc::Sender<TeamspeakRequest>,
    /// Volume, pause and the streams to drop, for the client.
    pub control: watch::Sender<AudioControl>,
    /// How far the client has sent the heard stream.
    pub heard: watch::Receiver<Heard>,
    /// The running config, the others hold its receivers.
    pub config: watch::Sender<Arc<Config>>,
    /// SIGHUP from `main`.
    pub reload_requests: mpsc::Receiver<()>,
}

impl Bot {
    /// `location` is where `!config reload` and SIGHUP read the config again.
    pub fn new(
        BotChannels {
            teamspeak_events,
            client_events,
            teamspeak_requests,
            control,
            heard,
            config,
            reload_requests,
        }: BotChannels,
        launcher: Box<dyn Launcher>,
        location: ConfigLocation,
        FleetLink {
            number,
            lookup_slots,
            changes,
            writes,
            roster,
        }: FleetLink,
    ) -> Self {
        let current = Arc::clone(&config.borrow());
        let (early_sender, early_parts) = mpsc::unbounded_channel();
        let mut bot = Self {
            player: Player::new(control, launcher, Arc::clone(&current)),
            events: Events::new(&current.events, Instant::now()),
            sounds: HashMap::new(),
            sound_lookups: JoinSet::new(),
            sound_tasks: HashMap::new(),
            waiting: None,
            held_goodbye: None,
            queue_waits_for_welcome: false,
            lookups: JoinSet::new(),
            pending: VecDeque::new(),
            early_parts,
            early_sender,
            results: HashMap::new(),
            searches: JoinSet::new(),
            running_searches: HashMap::new(),
            number,
            lookup_slots,
            changed: changes.subscribe(),
            changes,
            writes,
            roster,
            teamspeak_events,
            client_events,
            teamspeak_requests,
            heard,
            outbox: Vec::new(),
            config,
            location,
            reload_requests,
            reloads: JoinSet::new(),
            pictures: JoinSet::new(),
            picture_shown: false,
        };
        bot.prepare_sounds();
        bot
    }

    /// Runs until the client is gone.
    pub async fn run(mut self) {
        loop {
            // Every turn, the deadlines change with each event. Taken before `select!`,
            // where the other branches already borrow fields of `self`.
            let deadline = self.events.next_deadline();
            tokio::select! {
                event = self.teamspeak_events.recv() => match event {
                    Some(event) => self.handle_event(event),
                    None => break,
                },
                // `None` means the client is gone, the events branch ends the loop then.
                Some(event) = self.client_events.recv() => self.client_event(event),
                ended = self.player.ended() => self.finished(ended),
                Some(joined) = self.lookups.join_next_with_id() => self.lookup_done(joined),
                // Never `None`, the bot keeps a sender.
                Some((task, found)) = self.early_parts.recv() => self.lookup_part(task, found),
                Some(joined) = self.sound_lookups.join_next_with_id() => self.sound_found(joined),
                Some(joined) = self.searches.join_next_with_id() => self.search_done(joined),
                // SIGHUP has nobody to answer, the result goes to the log. It waits in the
                // channel while a reload or a set runs, see `config_busy`.
                Some(()) = self.reload_requests.recv(), if !self.config_busy() => {
                    self.start_reload("SIGHUP".into(), None);
                }
                // Like SIGHUP, it waits while a reload or a set runs.
                changed = self.changed.recv(), if !self.config_busy() => self.fleet_changed(changed),
                Some(joined) = self.reloads.join_next() => self.reload_done(joined),
                Some(joined) = self.pictures.join_next() => self.picture_done(joined),
                // A disabled branch still builds its future, so `unwrap` would panic without
                // a deadline. The placeholder is never awaited.
                _ = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    let actions = self.events.tick(self.player.is_playing(), Instant::now());
                    self.run_actions(actions);
                }
            }
            self.end_turn();
            self.send_outbox().await;
        }
    }

    /// After every turn of `run`, whatever happened in it: songs that waited for something
    /// that is over start, the events learn whether music plays, for their deadlines, and
    /// the picture of a song that ended gives way to `teamspeak.avatar`.
    fn end_turn(&mut self) {
        self.start_waiting_songs();
        self.end_picture();
        self.events
            .playing(self.player.is_playing(), Instant::now());
        let song = self.player.current().map(|current| Song {
            name: current.track.display_name().into_owned(),
            paused: current.paused,
        });
        self.roster.playing(self.number, song);
        let working = !self.pending.is_empty() || !self.player.queue_is_empty();
        self.roster.working(self.number, working);
    }

    /// The one place that starts the songs that waited for a welcome, once it is over:
    /// it ended, or a move cut it short. A new welcome in the same turn plays first, the
    /// songs wait for it. Starting follows `Player::can_start`, so a pause holds. Only
    /// ending a goodbye starts songs elsewhere, see `end_goodbye`.
    fn start_waiting_songs(&mut self) {
        if self.waiting.is_some() || !self.queue_waits_for_welcome {
            return;
        }
        self.queue_waits_for_welcome = false;
        if self.player.can_start() && !self.player.queue_is_empty() {
            self.player.start_queue();
            self.report();
        }
    }

    /// Sends the outbox to the client, in order.
    async fn send_outbox(&mut self) {
        for request in std::mem::take(&mut self.outbox) {
            // `Err` means the client has stopped, the request is dropped.
            let _ = self.teamspeak_requests.send(request).await;
        }
    }

    /// Queues a chat message for `send_outbox`.
    fn say(&mut self, to: ReplyTo, text: String) {
        self.outbox.push(TeamspeakRequest::SendMessage { to, text });
    }

    fn handle_event(&mut self, event: TeamspeakEvent) {
        match event {
            TeamspeakEvent::Message {
                reply_to,
                author,
                text,
            } => {
                if let Some(text) = self.command(&text, reply_to, &author) {
                    self.say(reply_to, text);
                }
            }
            TeamspeakEvent::ServerMessage { author, text } => self.server_message(&author, &text),
        }
    }

    /// The client's channel, connecting and heard streams, in the order they happened.
    fn client_event(&mut self, event: ClientEvent) {
        match event {
            ClientEvent::Channel(current) => self.channel_changed(current),
            ClientEvent::Connected => self.connected(),
            ClientEvent::Heard(stream) => self.heard(stream),
        }
    }

    /// The bot moved, or someone came to or left its channel.
    fn channel_changed(&mut self, current: CurrentChannel) {
        let actions = self
            .events
            .channel(current, self.player.is_playing(), Instant::now());
        self.run_actions(actions);
    }

    /// The client finished connecting.
    fn connected(&mut self) {
        let actions = self
            .events
            .connected(self.player.is_playing(), Instant::now());
        self.run_actions(actions);
    }

    /// Every stream up to `stream` was heard to its end.
    fn heard(&mut self, stream: u64) {
        self.player.played(stream);
        self.report();
    }

    /// A track ended, the player moves on.
    fn finished(&mut self, ended: Ended) {
        self.player.finished(ended);
        self.report();
    }

    /// Handles what the player reported. Called right after every player call that may
    /// start or stop something, so the messages keep their order with the replies.
    /// Repeats until nothing is left: the end of a welcome starts the queue, which may
    /// report again.
    fn report(&mut self) {
        loop {
            let notices = self.player.take_notices();
            if notices.is_empty() {
                return;
            }
            let mut failed = Vec::new();
            for notice in notices {
                // Failures are told before what came after them, the order stays.
                if !matches!(notice, Notice::CouldNotPlay { .. }) {
                    self.tell_failed(mem::take(&mut failed));
                }
                match notice {
                    Notice::CouldNotPlay { title, reason } => failed.push((title, reason)),
                    Notice::SongStarted => {
                        // The song plays already: a timer due now must not see the
                        // silence before it, or `on_idle` would end it at once.
                        let actions = self
                            .events
                            .song_started(self.player.is_playing(), Instant::now());
                        self.run_actions(actions);
                    }
                    Notice::SoundEnded => self.sound_ended(),
                    Notice::SoundInterrupted => self.sound_interrupted(),
                }
            }
            self.tell_failed(failed);
        }
    }

    /// Songs that could not play, one message per reason: a source that fails for every
    /// song (a music directory that is gone, a `yt-dlp` that does not start) would
    /// otherwise send one message per song of the queue. The reasons are fixed texts, so
    /// there are only a few.
    fn tell_failed(&mut self, failed: Vec<(String, String)>) {
        let mut by_reason: Vec<(String, Vec<String>)> = Vec::new();
        for (title, reason) in failed {
            match by_reason.iter_mut().find(|(known, _)| *known == reason) {
                Some((_, titles)) => titles.push(title),
                None => by_reason.push((reason, vec![title])),
            }
        }
        for (reason, titles) in by_reason {
            let text = match titles.as_slice() {
                [title] => format!("could not play {}: {reason}", chat::escape(title)),
                _ => format!("could not play {} songs: {reason}", titles.len()),
            };
            self.say(ReplyTo::Channel, text);
        }
    }
}

#[cfg(test)]
mod tests;
