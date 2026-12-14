use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    time::Duration,
};

use futures::StreamExt;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time,
};
use tsclientlib::{
    Connection, Identity, InMessage, MessageTarget, OutCommandExt, StreamItem, events::Event,
};
use tsproto_packets::packets::AudioData;

use crate::{
    Bot, REPLY_TIMEOUT, START_TIMEOUT,
    ear::{Ear, is_tone},
};

/// How long without a voice packet counts as silence. A packet comes every 20 ms while the
/// bot plays, so this is long enough for one lost on the way and short for a test.
const SILENCE: Duration = Duration::from_secs(1);

/// How long the bot must stay quiet after its `pong` in `nothing_more_from`. Long enough
/// for a reply to `!play` of a local file, which comes from a lookup in the background.
const QUIET: Duration = Duration::from_millis(500);

/// Where a chat message was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chat {
    Channel,
    /// To the listener alone.
    Private,
    Server,
}

/// A client's avatar as the listener sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Avatar {
    /// The MD5 of the image, as the client set it. Empty without an avatar.
    pub hash: String,
    /// The name of the file the server keeps it in, see `Stack::server_file`.
    pub file: String,
}

/// A chat message the listener got from someone else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    /// The nickname of the one who wrote it.
    pub from: String,
    pub chat: Chat,
    pub text: String,
}

/// A TeamSpeak client on the host that talks to the bot like a person would.
///
/// The connection lives in a task of its own, as tsclientlib needs its events polled all
/// the time to stay connected. The test talks to the task through channels: requests go
/// in, the messages it hears and what it sees of the server come out.
pub struct Listener {
    name: String,
    requests: mpsc::UnboundedSender<Request>,
    heard: mpsc::UnboundedReceiver<Heard>,
    /// Messages taken from `heard` while waiting for someone else, the oldest first.
    unread: VecDeque<Heard>,
    seen: watch::Receiver<Seen>,
    task: JoinHandle<()>,
}

struct Request {
    to: To,
    text: String,
}

enum To {
    Channel,
    /// A private message to the client with this nickname.
    Client(String),
}

/// The server as the listener sees it.
#[derive(Debug, Default)]
struct Seen {
    /// The whole channel list has arrived, the connection is ready.
    ready: bool,
    own_channel: Option<u64>,
    /// Nickname and channel of every client, the listener too.
    clients: HashMap<u16, (String, u64)>,
    /// How many voice packets each client sent the listener.
    voice: HashMap<u16, u64>,
    /// The last pitch heard from each client, see `Ear`.
    pitch: HashMap<u16, Pitch>,
    /// How many voice packets of each client did not decode.
    undecodable: HashMap<u16, u64>,
    avatars: HashMap<u16, Avatar>,
}

#[derive(Debug, Default, Clone, Copy)]
struct Pitch {
    hz: f32,
    /// How many windows of sound were heard, so a wait takes only a new one.
    windows: u64,
}

impl Seen {
    fn client_id(&self, nickname: &str) -> Option<u16> {
        self.clients
            .iter()
            .find(|(_, (name, _))| name == nickname)
            .map(|(id, _)| *id)
    }

    fn channel_of(&self, nickname: &str) -> Option<u64> {
        self.client_id(nickname).map(|id| self.clients[&id].1)
    }

    fn voice_of(&self, nickname: &str) -> u64 {
        self.client_id(nickname)
            .and_then(|id| self.voice.get(&id))
            .copied()
            .unwrap_or(0)
    }

    fn avatar_of(&self, nickname: &str) -> Option<&Avatar> {
        self.client_id(nickname)
            .and_then(|id| self.avatars.get(&id))
    }

    fn pitch_of(&self, nickname: &str) -> Option<Pitch> {
        self.client_id(nickname)
            .and_then(|id| self.pitch.get(&id))
            .copied()
    }

    /// The clients the listener sees, with the last pitch it heard and the packets that
    /// did not decode, for a failure message.
    fn summary(&self) -> Vec<String> {
        let mut clients: Vec<_> = self
            .clients
            .iter()
            .map(|(id, (name, _))| {
                let mut notes = Vec::new();
                if let Some(pitch) = self.pitch.get(id) {
                    notes.push(format!("last heard {:.0} Hz", pitch.hz));
                }
                if let Some(count) = self.undecodable.get(id) {
                    notes.push(format!("{count} packets did not decode"));
                }
                if notes.is_empty() {
                    name.clone()
                } else {
                    format!("{name} ({})", notes.join(", "))
                }
            })
            .collect();
        clients.sort_unstable();
        clients
    }
}

impl Listener {
    /// Connects as `name` with a new identity and waits until the server let it in.
    pub(crate) async fn connect(address: SocketAddr, name: &str) -> Self {
        let connection = Connection::build(address)
            .name(name.to_owned())
            .identity(Identity::create())
            .connect()
            .unwrap_or_else(|err| panic!("{name} could not connect to {address}: {err}"));
        let (requests, requests_rx) = mpsc::unbounded_channel();
        let (heard_tx, heard) = mpsc::unbounded_channel();
        let (seen_tx, seen) = watch::channel(Seen::default());
        let task = tokio::spawn(run(
            name.to_owned(),
            connection,
            requests_rx,
            heard_tx,
            seen_tx,
        ));
        let mut listener = Self {
            name: name.to_owned(),
            requests,
            heard,
            unread: VecDeque::new(),
            seen,
            task,
        };
        listener.wait_until("the server", |seen| seen.ready).await;
        listener
    }

    /// Waits until `bot` is in the listener's channel.
    pub async fn wait_for(&mut self, bot: &Bot) {
        let nickname = bot.nickname();
        self.wait_until(&format!("{nickname} in its channel"), |seen| {
            seen.own_channel.is_some() && seen.channel_of(nickname) == seen.own_channel
        })
        .await;
    }

    /// Writes `text` in the listener's channel.
    pub fn say(&self, text: &str) {
        self.request(To::Channel, text);
    }

    /// Writes `text` to `bot` in a private message.
    pub fn say_to(&self, bot: &Bot, text: &str) {
        self.request(To::Client(bot.nickname().to_owned()), text);
    }

    /// The next message from `bot`, which has `REPLY_TIMEOUT` to answer. Messages from
    /// others are kept for their own `reply_from`.
    pub async fn reply_from(&mut self, bot: &Bot) -> Heard {
        let nickname = bot.nickname();
        match self.next_from(nickname, REPLY_TIMEOUT).await {
            Some(heard) => heard,
            None => panic!(
                "{} got no answer from {nickname} in {} s, it heard from others: {:?}, \
                 it sees: {:?}",
                self.name,
                REPLY_TIMEOUT.as_secs(),
                self.unread,
                self.seen.borrow().summary()
            ),
        }
    }

    /// Asks `bot` `!ping` in private, its next message must be the answer. The bot handles
    /// what comes from the server in order, so after the answer it has caught up with
    /// everything the listener saw before asking, e.g. a bot that just joined.
    pub async fn answers_ping(&mut self, bot: &Bot) {
        self.say_to(bot, "!ping");
        let heard = self.reply_from(bot).await;
        assert_eq!(
            (heard.chat, heard.text.as_str()),
            (Chat::Private, "pong"),
            "{} said something before answering !ping",
            bot.nickname()
        );
    }

    /// Checks that `bot` said nothing more since the last of its messages the test took:
    /// `answers_ping`, then nothing for `QUIET`. The quiet part is for the replies the bot
    /// sends from work in the background, like the lookup of `!play`, which may come after
    /// the answer.
    pub async fn nothing_more_from(&mut self, bot: &Bot) {
        self.answers_ping(bot).await;
        if let Some(heard) = self.next_from(bot.nickname(), QUIET).await {
            panic!("{} said something more: {heard:?}", bot.nickname());
        }
    }

    /// How many voice packets the listener got from `bot` so far, 50 for every second of
    /// sound and one at the end of it.
    pub fn voice_from(&self, bot: &Bot) -> u64 {
        self.seen.borrow().voice_of(bot.nickname())
    }

    /// Waits until the listener hears `bot` play a sine of `hz` in a window of sound that
    /// starts after the call. The window that was open at the call is skipped, it may be
    /// mostly sound from before.
    pub async fn wait_for_tone_from(&mut self, bot: &Bot, hz: f32) {
        let nickname = bot.nickname();
        let before = self
            .seen
            .borrow()
            .pitch_of(nickname)
            .map_or(0, |pitch| pitch.windows);
        self.wait_until(&format!("{nickname} play {hz} Hz"), |seen| {
            seen.pitch_of(nickname)
                .is_some_and(|pitch| pitch.windows > before + 1 && is_tone(pitch.hz, hz))
        })
        .await;
    }

    /// The avatar of `bot`, its hash is empty while it has none.
    pub fn avatar(&self, bot: &Bot) -> Avatar {
        self.seen
            .borrow()
            .avatar_of(bot.nickname())
            .cloned()
            .unwrap_or_default()
    }

    /// Waits until `bot` has an avatar.
    pub async fn wait_for_avatar(&mut self, bot: &Bot) -> Avatar {
        let nickname = bot.nickname();
        self.wait_until(&format!("an avatar of {nickname}"), |seen| {
            seen.avatar_of(nickname)
                .is_some_and(|avatar| !avatar.hash.is_empty())
        })
        .await;
        self.avatar(bot)
    }

    /// Waits until `bot` has sent no voice for `SILENCE`, giving up after `REPLY_TIMEOUT`.
    pub async fn wait_for_silence_from(&mut self, bot: &Bot) {
        let nickname = bot.nickname();
        let deadline = time::Instant::now() + REPLY_TIMEOUT;
        loop {
            let before = self.seen.borrow().voice_of(nickname);
            time::sleep(SILENCE).await;
            if self.seen.borrow().voice_of(nickname) == before {
                return;
            }
            assert!(
                time::Instant::now() < deadline,
                "{} still hears {nickname} after {} s",
                self.name,
                REPLY_TIMEOUT.as_secs()
            );
        }
    }

    /// The next message from `nickname` within `wait`, an earlier one kept in `unread`
    /// first. Messages from others go to `unread`.
    async fn next_from(&mut self, nickname: &str, wait: Duration) -> Option<Heard> {
        if let Some(at) = self.unread.iter().position(|heard| heard.from == nickname) {
            return self.unread.remove(at);
        }
        let deadline = time::Instant::now() + wait;
        loop {
            match time::timeout_at(deadline, self.heard.recv()).await {
                Ok(Some(heard)) if heard.from == nickname => return Some(heard),
                Ok(Some(heard)) => self.unread.push_back(heard),
                Ok(None) => panic!("{}", self.stopped()),
                Err(_) => return None,
            }
        }
    }

    fn request(&self, to: To, text: &str) {
        let text = text.to_owned();
        self.requests
            .send(Request { to, text })
            .unwrap_or_else(|_| panic!("{}", self.stopped()));
    }

    async fn wait_until(&mut self, what: &str, done: impl FnMut(&Seen) -> bool) {
        // Only whether it ended, the borrow of `seen` ends with it.
        let ended = time::timeout(START_TIMEOUT, self.seen.wait_for(done))
            .await
            .map(|waited| waited.is_ok());
        match ended {
            Ok(true) => {}
            Ok(false) => panic!("{}, waiting for {what}", self.stopped()),
            Err(_) => panic!(
                "{} did not see {what} in {} s, it sees: {:?}",
                self.name,
                START_TIMEOUT.as_secs(),
                self.seen.borrow().summary()
            ),
        }
    }

    fn stopped(&self) -> String {
        format!(
            "the connection of {} ended, the lines of [{}] above say why",
            self.name, self.name
        )
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The task that owns the connection. It ends when the connection does or the listener
/// is dropped, and the channels close with it, so a test waiting on them fails at once.
async fn run(
    name: String,
    mut connection: Connection,
    mut requests: mpsc::UnboundedReceiver<Request>,
    heard: mpsc::UnboundedSender<Heard>,
    seen: watch::Sender<Seen>,
) {
    let mut ears = HashMap::new();
    loop {
        tokio::select! {
            // The `async` block keeps the temporary stream alive while `next()` waits.
            item = async { connection.events().next().await } => match item {
                Some(Ok(StreamItem::BookEvents(events))) => {
                    pass_on_messages(&name, &connection, &events, &heard);
                    publish(&name, &connection, &seen);
                }
                Some(Ok(StreamItem::MessageEvent(InMessage::ChannelListFinished(_)))) => {
                    seen.send_modify(|seen| seen.ready = true);
                    publish(&name, &connection, &seen);
                }
                Some(Ok(StreamItem::Audio(packet))) => {
                    if let AudioData::S2C { from, data, .. }
                    | AudioData::S2CWhisper { from, data, .. } = packet.data().data()
                    {
                        let from = *from;
                        seen.send_modify(|seen| *seen.voice.entry(from).or_default() += 1);
                        hear(&name, &mut ears, from, data, &seen);
                    }
                }
                Some(Ok(StreamItem::MessageResult(_, Err(err)))) => {
                    println!("[{name}] the server refused a message: {err}");
                }
                // tsclientlib connects again on its own, what was said meanwhile is lost.
                Some(Ok(StreamItem::DisconnectedTemporarily(reason))) => {
                    println!("[{name}] disconnected, connecting again: {reason:?}");
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => {
                    println!("[{name}] connection failed: {err}");
                    return;
                }
                None => {
                    println!("[{name}] the connection ended");
                    return;
                }
            },
            request = requests.recv() => {
                let Some(request) = request else { return };
                if let Err(err) = send(&mut connection, request) {
                    println!("[{name}] cannot write: {err}");
                }
            }
        }
    }
}

/// Passes a voice packet of client `from` to its ear and publishes the pitch when the ear
/// has a new one. An empty packet ends a stretch of sound, the client starts a fresh
/// encoder after it, so the ear goes with it. Only the first packet that does not decode is
/// printed, the failure message of a wait has the count.
fn hear(
    name: &str,
    ears: &mut HashMap<u16, Ear>,
    from: u16,
    opus: &[u8],
    seen: &watch::Sender<Seen>,
) {
    if opus.is_empty() {
        ears.remove(&from);
        return;
    }
    match ears.entry(from).or_insert_with(Ear::new).hear(opus) {
        Ok(Some(hz)) => seen.send_modify(|seen| {
            let pitch = seen.pitch.entry(from).or_default();
            pitch.hz = hz;
            pitch.windows += 1;
        }),
        Ok(None) => {}
        Err(err) => seen.send_modify(|seen| {
            let count = seen.undecodable.entry(from).or_default();
            if *count == 0 {
                println!("[{name}] a voice packet of client {from} does not decode: {err}");
            }
            *count += 1;
        }),
    }
}

fn send(connection: &mut Connection, Request { to, text }: Request) -> Result<(), String> {
    let state = connection.get_state().map_err(|err| err.to_string())?;
    let target = match to {
        To::Channel => MessageTarget::Channel,
        To::Client(nickname) => state
            .clients
            .values()
            .find(|client| client.name == nickname)
            .map(|client| MessageTarget::Client(client.id))
            .ok_or_else(|| format!("{nickname} is not on the server"))?,
    };
    // The command owns its text, so `state` is no longer borrowed when it is sent.
    let command = state.send_message(target, &text);
    // The answer comes as a `MessageResult` event, `run` prints a refusal.
    command
        .send_with_result(connection)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn pass_on_messages(
    name: &str,
    connection: &Connection,
    events: &[Event],
    heard: &mpsc::UnboundedSender<Heard>,
) {
    let state = match connection.get_state() {
        Ok(state) => state,
        Err(err) => {
            println!("[{name}] messages lost, no connection state: {err}");
            return;
        }
    };
    for event in events {
        if let Event::Message {
            target,
            invoker,
            message,
        } = event
            && invoker.id != state.own_client
        {
            let chat = match target {
                MessageTarget::Channel => Chat::Channel,
                MessageTarget::Server => Chat::Server,
                MessageTarget::Client(_) | MessageTarget::Poke(_) => Chat::Private,
            };
            // Nobody waits for it once the test is over.
            let _ = heard.send(Heard {
                from: invoker.name.clone(),
                chat,
                text: message.clone(),
            });
        }
    }
}

fn publish(name: &str, connection: &Connection, seen: &watch::Sender<Seen>) {
    let state = match connection.get_state() {
        Ok(state) => state,
        Err(err) => {
            println!("[{name}] no connection state: {err}");
            return;
        }
    };
    let clients = state
        .clients
        .values()
        .map(|client| (client.id.0, (client.name.clone(), client.channel.0)))
        .collect();
    // TeamSpeak clients find an avatar by the client's unique ID in a form of its own.
    let avatars = state
        .clients
        .values()
        .map(|client| {
            let avatar = Avatar {
                hash: client.avatar_hash.clone(),
                file: client
                    .uid
                    .as_ref()
                    .map(|uid| format!("avatar_{}", uid.as_avatar()))
                    .unwrap_or_default(),
            };
            (client.id.0, avatar)
        })
        .collect();
    let own_channel = state
        .clients
        .get(&state.own_client)
        .map(|client| client.channel.0);
    seen.send_modify(|seen| {
        seen.clients = clients;
        seen.avatars = avatars;
        seen.own_channel = own_channel;
    });
}
