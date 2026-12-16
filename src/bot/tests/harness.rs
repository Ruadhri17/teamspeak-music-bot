use std::{
    fs,
    num::NonZeroUsize,
    path::Path,
    sync::{Arc, Mutex},
};

use tempfile::TempDir;
use tokio::sync::{OwnedSemaphorePermit, mpsc, watch};

use crate::{
    audio::{AudioInput, FRAME_DURATION, PlayResult},
    bot::{Bot, BotChannels, FleetLink, lookups::MAX_LOOKUPS},
    config::{BotNumber, Config, ConfigLocation, SourceKind},
    events::Action,
    permissions::Role,
    player::{Ended, Launcher, PlaybackId},
    process::Stopper,
    teamspeak::{
        AudioControl, Author, ClientEvent, CurrentChannel, Heard, ReplyTo, TeamspeakEvent,
        TeamspeakRequest,
    },
};

#[derive(Clone, Default)]
pub struct FakeLauncher {
    kept: Arc<Mutex<Option<Vec<AudioInput>>>>,
    on_done: Arc<Mutex<Vec<OnDone>>>,
}

type OnDone = Box<dyn FnOnce(PlayResult) + Send>;

impl Launcher for FakeLauncher {
    fn launch(&mut self, input: AudioInput, _stream: u64, _stop: Stopper, on_done: OnDone) {
        if let Some(kept) = self.kept.lock().unwrap().as_mut() {
            kept.push(input);
        }
        self.on_done.lock().unwrap().push(on_done);
    }
}

pub struct Harness {
    pub bot: Bot,
    pub dir: TempDir,
    pub scripts: Option<TempDir>,
    launcher: FakeLauncher,
    control: watch::Receiver<AudioControl>,
    heard: watch::Sender<Heard>,
    pub config: watch::Receiver<Arc<Config>>,
    pub link: FleetLink,
    _reload_requests: mpsc::Sender<()>,
    _teamspeak_events: mpsc::Sender<TeamspeakEvent>,
    _client_events: mpsc::UnboundedSender<ClientEvent>,
    _teamspeak_requests: mpsc::Receiver<TeamspeakRequest>,
}

impl Harness {
    pub fn new() -> Self {
        Self::with_page_size(15)
    }

    pub fn with_page_size(page_size: usize) -> Self {
        Self::with_config(|config| {
            config.queue.show_page_size = NonZeroUsize::new(page_size).unwrap();
        })
    }

    pub fn with_yt_dlp(script: &str) -> Self {
        Self::with_yt_dlp_and(script, |_| {})
    }

    pub fn with_yt_dlp_and(script: &str, edit: impl FnOnce(&mut Config)) -> Self {
        Self::with_yt_dlp_in(script, |config, _| edit(config))
    }

    pub fn with_yt_dlp_in(script: &str, edit: impl FnOnce(&mut Config, &Path)) -> Self {
        let scripts = tempfile::tempdir().unwrap();
        let path = crate::test_util::script(scripts.path(), "yt-dlp", script);

        let mut harness = Self::with_config_in(|config, dir| {
            config.sources.default = SourceKind::Youtube;
            config.paths.yt_dlp_path = path;
            edit(config, dir);
        });
        harness.scripts = Some(scripts);
        harness
    }

    pub fn with_config(edit: impl FnOnce(&mut Config)) -> Self {
        Self::with_config_in(|config, _| edit(config))
    }

    pub fn with_config_in(edit: impl FnOnce(&mut Config, &Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.mp3", "b.mp3", "c.mp3", "bye.wav", "hi.wav"] {
            fs::write(dir.path().join(name), b"audio").unwrap();
        }

        let mut config = Config::default();
        config.sources.default = SourceKind::Local;
        config.sources.local.music_dir = Some(dir.path().to_path_buf());
        config.paths.yt_dlp_path = dir.path().join("no-yt-dlp");
        edit(&mut config, dir.path());
        let location = ConfigLocation::new(dir.path().join("config.toml"))
            .unwrap()
            .for_bot(BotNumber::FIRST);
        fs::write(location.file_path(), toml::to_string(&config).unwrap()).unwrap();
        let proxy = config.sources.youtube.proxy.take();
        let mut config = location.load().unwrap();
        config.sources.youtube.proxy = proxy;

        let (events_tx, events_rx) = mpsc::channel(8);
        let (client_events_tx, client_events_rx) = mpsc::unbounded_channel();
        let (requests_tx, requests_rx) = mpsc::channel(8);
        let (control_tx, control_rx) = watch::channel(AudioControl::default());
        let (heard_tx, heard_rx) = watch::channel(Heard::default());
        let link = FleetLink::new(config.sources.max_parallel_lookups);
        let (config_tx, config_rx) = watch::channel(Arc::new(config));
        let (reload_tx, reload_rx) = mpsc::channel(1);
        let launcher = FakeLauncher::default();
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
            Box::new(launcher.clone()),
            location,
            link.clone(),
        );

        Self {
            bot,
            dir,
            scripts: None,
            launcher,
            control: control_rx,
            heard: heard_tx,
            config: config_rx,
            link,
            _reload_requests: reload_tx,
            _teamspeak_events: events_tx,
            _client_events: client_events_tx,
            _teamspeak_requests: requests_rx,
        }
    }

    pub fn keep_inputs(&self) {
        *self.launcher.kept.lock().unwrap() = Some(Vec::new());
    }

    pub fn take_input(&self) -> AudioInput {
        self.launcher
            .kept
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .pop()
            .unwrap()
    }

    pub fn run(&mut self, actions: &[Action]) {
        self.bot.run_actions(actions.to_vec());
        self.bot.end_turn();
    }

    pub fn channel(&mut self, current: CurrentChannel) {
        self.bot.client_event(ClientEvent::Channel(current));
        self.bot.end_turn();
    }

    pub fn connected(&mut self) {
        self.bot.client_event(ClientEvent::Connected);
        self.bot.end_turn();
    }

    pub fn sound(&self) -> Option<&str> {
        self.bot.player.sound()
    }

    pub fn send(&mut self, text: &str) -> Option<String> {
        self.send_from(ReplyTo::Channel, text)
    }

    pub fn send_from(&mut self, reply_to: ReplyTo, text: &str) -> Option<String> {
        let id = match reply_to {
            ReplyTo::Client(id) => id,
            ReplyTo::Channel => 1,
        };
        self.send_as(reply_to, &user(id), text)
    }

    pub fn send_as(&mut self, reply_to: ReplyTo, author: &Author, text: &str) -> Option<String> {
        let reply = self.bot.command(text, reply_to, author);
        self.bot.end_turn();
        reply
    }

    pub async fn next_lookup(&mut self) {
        let joined = self.bot.lookups.join_next_with_id().await.unwrap();
        self.bot.lookup_done(joined);
        self.bot.end_turn();
    }

    pub async fn add(&mut self, names: &[&str]) {
        for batch in names.chunks(MAX_LOOKUPS) {
            for name in batch {
                assert_eq!(self.send(&format!("!play {name}")), None);
            }
            self.settle().await;
        }
    }

    pub async fn add_outbox(&mut self, text: &str) -> Vec<(ReplyTo, String)> {
        assert_eq!(self.send(text), None);
        self.settle().await;
        self.outbox()
    }

    pub async fn settle_reloads(&mut self) {
        while let Some(joined) = self.bot.reloads.join_next().await {
            self.bot.reload_done(joined);
            self.bot.end_turn();
        }
    }

    pub async fn settle(&mut self) {
        while let Some(joined) = self.bot.lookups.join_next_with_id().await {
            self.bot.lookup_done(joined);
            self.bot.end_turn();
        }
    }

    pub async fn settle_pictures(&mut self) {
        while let Some(joined) = self.bot.pictures.join_next().await {
            self.bot.picture_done(joined);
            self.bot.end_turn();
        }
    }

    pub async fn settle_searches(&mut self) {
        while let Some(joined) = self.bot.searches.join_next_with_id().await {
            self.bot.search_done(joined);
            self.bot.end_turn();
        }
    }

    pub async fn settle_sounds(&mut self) {
        while let Some(joined) = self.bot.sound_lookups.join_next_with_id().await {
            self.bot.sound_found(joined);
        }
    }

    pub async fn take_lookup_slots(&self) -> OwnedSemaphorePermit {
        let free = self.bot.lookup_slots.available_permits();
        Arc::clone(&self.bot.lookup_slots)
            .acquire_many_owned(free.try_into().unwrap())
            .await
            .unwrap()
    }

    pub async fn next_part(&mut self) {
        let (task, found) = self.bot.early_parts.recv().await.unwrap();
        self.bot.lookup_part(task, found);
        self.bot.end_turn();
    }

    pub fn playing(&self) -> Option<&str> {
        self.bot.player.playing()
    }

    pub fn paused(&self) -> Option<&str> {
        self.bot.player.paused()
    }

    pub fn is_idle(&self) -> bool {
        self.bot.player.is_idle()
    }

    pub fn heard_for(&self, stream: u64, seconds: u64) {
        let per_second = 1000 / FRAME_DURATION.as_millis() as u64;
        self.heard.send_replace(Heard {
            stream,
            frames: seconds * per_second,
        });
    }

    pub fn current_id(&self) -> PlaybackId {
        self.bot.player.current_id()
    }

    pub fn current_stop(&self) -> Stopper {
        self.bot.player.current_stop()
    }

    pub fn finish_current(&mut self) {
        let id = self.current_id();
        self.bot.finished(Ended {
            id,
            failure: None,
            end_frame: true,
        });
        self.bot.end_turn();
    }

    pub async fn end_audio(&mut self, result: PlayResult) {
        let on_done = self.launcher.on_done.lock().unwrap().pop().unwrap();
        std::thread::spawn(move || on_done(result)).join().unwrap();
        let ended = self.bot.player.ended().await;
        self.bot.finished(ended);
        self.bot.end_turn();
    }

    pub fn finish_current_id(&mut self, id: PlaybackId) {
        self.bot.finished(Ended {
            id,
            failure: None,
            end_frame: true,
        });
        self.bot.end_turn();
    }

    pub fn track_heard(&mut self) {
        let id = self.current_id();
        self.finish_current();
        self.played(id);
    }

    pub fn sound_heard(&mut self) {
        let id = self.current_id();
        self.bot.finished(Ended {
            id,
            failure: None,
            end_frame: true,
        });
        self.bot.end_turn();
        self.played(id);
    }

    pub fn played(&mut self, id: PlaybackId) {
        self.bot.client_event(ClientEvent::Heard(id.0));
        self.bot.end_turn();
    }

    pub fn fail_current(&mut self, reason: &str) {
        let id = self.current_id();
        self.bot.finished(Ended {
            id,
            failure: Some(reason.to_owned()),
            end_frame: true,
        });
        self.bot.end_turn();
    }

    pub fn outbox(&mut self) -> Vec<(ReplyTo, String)> {
        self.teamspeak_requests()
            .into_iter()
            .map(|request| match request {
                TeamspeakRequest::SendMessage { to, text } => (to, text),
                other => panic!("not a message: {other:?}"),
            })
            .collect()
    }

    pub fn teamspeak_requests(&mut self) -> Vec<TeamspeakRequest> {
        std::mem::take(&mut self.bot.outbox)
    }

    pub fn control(&self) -> AudioControl {
        self.control.borrow().clone()
    }

    pub fn queued(&self) -> Vec<String> {
        self.bot.player.queued()
    }
}

pub fn reply(text: &str) -> Option<String> {
    Some(text.to_string())
}

pub fn on_channel(text: &str) -> Vec<(ReplyTo, String)> {
    vec![(ReplyTo::Channel, text.to_owned())]
}

pub fn author(id: u16, role: Role, in_bot_channel: bool) -> Author {
    Author {
        id,
        uid: Some(format!("uid{id}")),
        name: format!("user{id}"),
        role,
        fleet_admin: role == Role::Admin,
        in_bot_channel,
        channel: Some(100 + u64::from(id)),
    }
}

pub fn user(id: u16) -> Author {
    author(id, Role::User, true)
}
