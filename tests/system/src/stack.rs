use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    process,
    sync::atomic::{AtomicU32, Ordering},
};

use testcontainers::{ContainerAsync, GenericImage, core::IntoContainerPort};

use crate::{Bot, Listener, Server, bot, server::VOICE_PORT};

/// One test's world: a fresh server, and the bots and listeners on it. Everything goes away
/// when the test ends, the containers with it.
pub struct Stack {
    run: String,
    server_ip: IpAddr,
    /// Where the listeners on the host reach the server.
    listener_address: SocketAddr,
    /// The bot services, before the server so they leave it before it stops.
    bots: Vec<ContainerAsync<GenericImage>>,
    _server: ContainerAsync<GenericImage>,
}

impl Stack {
    /// Starts `server` in a container and waits until it takes connections.
    pub async fn start(server: Server) -> Self {
        let run = run_id();
        let container = server.start(&run).await;
        // The bot reaches the server inside Docker, the listeners from the host through
        // the mapped port.
        let server_ip = container
            .get_bridge_ip_address()
            .await
            .expect("the server container has an address");
        let host_port = container
            .get_host_port_ipv4(VOICE_PORT.udp())
            .await
            .expect("the voice port is mapped to the host");
        Self {
            run,
            server_ip,
            listener_address: (Ipv4Addr::LOCALHOST, host_port).into(),
            bots: Vec::new(),
            _server: container,
        }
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
        let label = match self.bots.len() {
            0 => "bot".to_owned(),
            count => format!("bot{}", count + 1),
        };
        let (container, bots) = bot::start(&self.run, &label, self.server_ip, nickname).await;
        self.bots.push(container);
        bots
    }

    /// A TeamSpeak client called `name`, connected and in the default channel.
    pub async fn listener(&self, name: &str) -> Listener {
        Listener::connect(self.listener_address, name).await
    }
}

/// Names the containers of one test: the process, as the runner may start one per test,
/// and a counter for the stacks of one process. `just system-test` removes the containers
/// of processes that are gone, left by a run stopped halfway.
fn run_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("{}-{}", process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}
