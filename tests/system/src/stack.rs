use std::{
    net::{Ipv4Addr, SocketAddr},
    process,
    sync::atomic::{AtomicU32, Ordering},
};

use testcontainers::{
    ContainerAsync, GenericImage,
    core::{ExecCommand, IntoContainerPort},
};

use crate::{
    Bot, Listener, Server,
    bot::{self, AVATAR, Extra, NOT_AN_IMAGE},
    server::VOICE_PORT,
};

/// One test's world: a fresh server on a Docker network of its own, and the bots and
/// listeners on it. A bot of another test, even one left behind by a run stopped halfway,
/// cannot reach this server. Everything goes away when the test ends, the containers and
/// the network with them.
pub struct Stack {
    /// Names the network and the containers, see `run_id`.
    run: String,
    /// Where the listeners on the host reach the server. It may change when the server
    /// restarts.
    listener_address: SocketAddr,
    /// The bot services, before the server so they leave it before it stops.
    bots: Vec<ContainerAsync<GenericImage>>,
    server: Server,
    container: ContainerAsync<GenericImage>,
}

impl Stack {
    /// Starts `server` in a container and waits until it takes connections.
    pub async fn start(server: Server) -> Self {
        let run = run_id();
        let container = server.start(&run).await;
        let listener_address = listener_address(&container).await;
        Self {
            run,
            listener_address,
            bots: Vec::new(),
            server,
            container,
        }
    }

    /// Stops the server and starts it again, as an update of the server would, and waits
    /// until it takes connections again. It keeps its channels and its data. The port on
    /// the host may change: listeners connected before lose the server for good, connect
    /// new ones.
    pub async fn restart_server(&mut self) {
        self.server.restart(&self.container).await;
        self.listener_address = listener_address(&self.container).await;
    }

    /// The usual start of a test: `server`, the bot `TestBot` and the listener `alice` in
    /// its channel. Keep the stack in a named variable, `_stack`, as `_` would drop it and
    /// the containers with it at once.
    pub async fn with_bot(server: Server) -> (Self, Bot, Listener) {
        let mut stack = Self::start(server).await;
        let bot = stack.bot("TestBot").await;
        let mut alice = stack.listener("alice").await;
        alice.wait_for(&bot).await;
        (stack, bot, alice)
    }

    /// The bot with `nickname`, on its way to the server.
    pub async fn bot(&mut self, nickname: &str) -> Bot {
        let [bot] = self.fleet(nickname).await;
        bot
    }

    /// A service of `N` bots, `nickname`, `nickname 2` and so on, on their way to the
    /// server. Every bot waits at home, none is parked.
    pub async fn fleet<const N: usize>(&mut self, nickname: &str) -> [Bot; N] {
        self.service(nickname, Extra::Nothing).await
    }

    /// The bot with `nickname` and an avatar, on its way to the server.
    pub async fn bot_with_avatar(&mut self, nickname: &str) -> Bot {
        let [bot] = self.service(nickname, Extra::Avatar(AVATAR)).await;
        bot
    }

    /// The bot with `nickname` and an avatar that is not an image, on its way to the server.
    pub async fn bot_with_broken_avatar(&mut self, nickname: &str) -> Bot {
        let [bot] = self.service(nickname, Extra::Avatar(NOT_AN_IMAGE)).await;
        bot
    }

    async fn service<const N: usize>(&mut self, nickname: &str, extra: Extra) -> [Bot; N] {
        let label = match self.bots.len() {
            0 => "bot".to_owned(),
            count => format!("bot{}", count + 1),
        };
        let (container, bots) = bot::start(&self.run, &label, nickname, extra).await;
        self.bots.push(container);
        bots
    }

    /// A TeamSpeak client called `name`, connected and in the default channel.
    pub async fn listener(&self, name: &str) -> Listener {
        Listener::connect(self.listener_address, name).await
    }

    /// The file `name` the server keeps for itself, like an avatar, read in its container.
    /// The listeners on the host cannot download it: the server sends them to its file
    /// transfer port, which is not published.
    pub async fn server_file(&self, name: &str) -> Vec<u8> {
        let find = [
            "find", ".", "-name", name, "-type", "f", "-exec", "cat", "{}", "+",
        ];
        let mut found = self
            .container
            .exec(ExecCommand::new(find))
            .await
            .unwrap_or_else(|err| panic!("cannot look for {name} on the server: {err}"));
        let file = found
            .stdout_to_vec()
            .await
            .expect("the output of find can be read");
        assert!(!file.is_empty(), "the server has no file {name}");
        file
    }

    /// Everything the bot services logged so far, for a test that checks what a bot did
    /// not log.
    pub async fn bot_log(&self) -> String {
        let mut log = Vec::new();
        for bot in &self.bots {
            log.extend(
                bot.stdout_to_vec()
                    .await
                    .expect("the log of a bot can be read"),
            );
            log.extend(
                bot.stderr_to_vec()
                    .await
                    .expect("the log of a bot can be read"),
            );
        }
        String::from_utf8_lossy(&log).into_owned()
    }
}

/// Where the listeners on the host reach `server`, through its mapped port.
async fn listener_address(server: &ContainerAsync<GenericImage>) -> SocketAddr {
    let port = server
        .get_host_port_ipv4(VOICE_PORT.udp())
        .await
        .expect("the voice port is mapped to the host");
    (Ipv4Addr::LOCALHOST, port).into()
}

/// Names the network and the containers of one test: the process, as the runner may start
/// one per test, and a counter for the stacks of one process. `just system-test` removes
/// the containers and networks of processes that are gone, left by a run stopped halfway,
/// keep the format in step with it.
fn run_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("tsmusic-test-{}-{next}", process::id())
}
