use std::{
    net::IpAddr,
    process,
    sync::atomic::{AtomicU32, Ordering},
};

use testcontainers::{ContainerAsync, GenericImage};

use crate::{Bot, Listener, Server, server::VOICE_PORT};

/// One test's world: a fresh server, and the bots and listeners on it. Everything goes away
/// when the test ends, the containers with it.
pub struct Stack {
    run: String,
    server_ip: IpAddr,
    host_port: u16,
    // Dropped last, after the bots and listeners of the test.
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
            .get_host_port_ipv4(testcontainers::core::ContainerPort::Udp(VOICE_PORT))
            .await
            .expect("the voice port is mapped to the host");
        Self {
            run,
            server_ip,
            host_port,
            _server: container,
        }
    }

    /// The bot with `nickname`, on its way to the server.
    pub async fn bot(&self, nickname: &str) -> Bot {
        Bot::start(&self.run, self.server_ip, nickname).await
    }

    /// A TeamSpeak client called `name`, connected and in the default channel.
    pub async fn listener(&self, name: &str) -> Listener {
        Listener::connect(&format!("127.0.0.1:{}", self.host_port), name).await
    }
}

/// Names the containers of one test: the process, as the runner may start one per test,
/// and a counter for the stacks of one process.
fn run_id() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("{}-{}", process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}
