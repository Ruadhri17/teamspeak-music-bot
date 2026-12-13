use std::collections::HashMap;

use futures::StreamExt;
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time,
};
use tsclientlib::{
    Connection, Identity, InMessage, MessageTarget, OutCommandExt, StreamItem, events::Event,
};

use crate::{Bot, REPLY_TIMEOUT, START_TIMEOUT};

/// A chat message the listener got from someone else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    /// The nickname of the one who wrote it.
    pub from: String,
    /// Written to the listener alone, not to the channel.
    pub private: bool,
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
    seen: watch::Receiver<Seen>,
    task: JoinHandle<()>,
}

enum Request {
    SayInChannel(String),
}

/// The server as the listener sees it.
#[derive(Debug, Default)]
struct Seen {
    /// The whole channel list has arrived, the connection is ready.
    ready: bool,
    own_channel: Option<u64>,
    /// Nickname and channel of every client, the listener too.
    clients: HashMap<u16, (String, u64)>,
}

impl Listener {
    /// Connects as `name` with a new identity and waits until the server let it in.
    pub(crate) async fn connect(address: &str, name: &str) -> Self {
        let connection = Connection::build(address.to_owned())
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
            seen.own_channel.is_some_and(|own| {
                seen.clients
                    .values()
                    .any(|(name, channel)| name == nickname && *channel == own)
            })
        })
        .await;
    }

    /// Writes `text` in the listener's channel.
    pub fn say(&self, text: &str) {
        self.requests
            .send(Request::SayInChannel(text.to_owned()))
            .unwrap_or_else(|_| panic!("{} lost its connection", self.name));
    }

    /// The next message from `bot`, which has `REPLY_TIMEOUT` to answer. Messages from
    /// others are skipped.
    pub async fn reply_from(&mut self, bot: &Bot) -> Heard {
        let deadline = time::Instant::now() + REPLY_TIMEOUT;
        loop {
            match time::timeout_at(deadline, self.heard.recv()).await {
                Ok(Some(heard)) if heard.from == bot.nickname() => return heard,
                Ok(Some(_)) => {}
                Ok(None) => panic!("{} lost its connection", self.name),
                Err(_) => panic!(
                    "{} got no answer from {} in {} s",
                    self.name,
                    bot.nickname(),
                    REPLY_TIMEOUT.as_secs()
                ),
            }
        }
    }

    async fn wait_until(&mut self, what: &str, done: impl FnMut(&Seen) -> bool) {
        match time::timeout(START_TIMEOUT, self.seen.wait_for(done)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => panic!("{} lost its connection waiting for {what}", self.name),
            Err(_) => panic!(
                "{} did not see {what} in {} s",
                self.name,
                START_TIMEOUT.as_secs()
            ),
        }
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
    loop {
        tokio::select! {
            // The `async` block keeps the temporary stream alive while `next()` waits.
            item = async { connection.events().next().await } => match item {
                Some(Ok(StreamItem::BookEvents(events))) => {
                    pass_on_messages(&connection, &events, &heard);
                    publish(&connection, &seen);
                }
                Some(Ok(StreamItem::MessageEvent(InMessage::ChannelListFinished(_)))) => {
                    seen.send_modify(|seen| seen.ready = true);
                    publish(&connection, &seen);
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => {
                    println!("[{name}] connection failed: {err}");
                    return;
                }
                None => return,
            },
            request = requests.recv() => match request {
                Some(Request::SayInChannel(text)) => {
                    let command = match connection.get_state() {
                        Ok(state) => state.send_message(MessageTarget::Channel, &text),
                        Err(err) => {
                            println!("[{name}] cannot write: {err}");
                            return;
                        }
                    };
                    if let Err(err) = command.send(&mut connection) {
                        println!("[{name}] cannot write: {err}");
                        return;
                    }
                }
                None => return,
            },
        }
    }
}

fn pass_on_messages(
    connection: &Connection,
    events: &[Event],
    heard: &mpsc::UnboundedSender<Heard>,
) {
    let Ok(state) = connection.get_state() else {
        return;
    };
    for event in events {
        if let Event::Message {
            target,
            invoker,
            message,
        } = event
            && invoker.id != state.own_client
        {
            // Nobody waits for it once the test is over.
            let _ = heard.send(Heard {
                from: invoker.name.clone(),
                private: !matches!(target, MessageTarget::Channel),
                text: message.clone(),
            });
        }
    }
}

fn publish(connection: &Connection, seen: &watch::Sender<Seen>) {
    let Ok(state) = connection.get_state() else {
        return;
    };
    let clients = state
        .clients
        .values()
        .map(|client| (client.id.0, (client.name.clone(), client.channel.0)))
        .collect();
    let own_channel = state
        .clients
        .get(&state.own_client)
        .map(|client| client.channel.0);
    seen.send_modify(|seen| {
        seen.clients = clients;
        seen.own_channel = own_channel;
    });
}
