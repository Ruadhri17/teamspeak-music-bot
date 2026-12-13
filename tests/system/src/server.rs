use std::time::Duration;

use testcontainers::{
    ContainerAsync, GenericImage, ImageExt,
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
};
use tokio::time;

use crate::{
    START_TIMEOUT,
    logs::{Prefixed, follow},
};

/// The port of the server inside its container. The host gets a free one mapped to it.
pub(crate) const VOICE_PORT: u16 = 9987;

/// The name the bots reach the server by. Each test has a network of its own, so the name
/// is the same in every test.
pub(crate) const SERVER_HOST: &str = "server";

/// How often a restarting server is asked whether it takes connections again.
const POLL: Duration = Duration::from_millis(200);

/// Both servers log this line once the voice port is open, after every start. The file
/// transfer port has its own.
fn ready_line() -> String {
    format!("listening on 0.0.0.0:{VOICE_PORT}")
}

/// A TeamSpeak server the tests run against. The images are the ones of
/// dev/docker-compose.yml, keep them in step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Server {
    Ts3,
    Ts6,
}

impl Server {
    /// The name of its container and the mark of its logs.
    fn name(self) -> &'static str {
        match self {
            Self::Ts3 => "ts3",
            Self::Ts6 => "ts6",
        }
    }

    /// A fresh server in a container of its own on the network `run`, once it takes
    /// connections.
    pub(crate) async fn start(self, run: &str) -> ContainerAsync<GenericImage> {
        let (image, tag, license) = match self {
            Self::Ts3 => ("teamspeak", "3.13.8", "TS3SERVER_LICENSE"),
            Self::Ts6 => (
                "teamspeaksystems/teamspeak6-server",
                "6.0.0-beta15",
                "TSSERVER_LICENSE_ACCEPTED",
            ),
        };
        let name = self.name();
        GenericImage::new(image, tag)
            .with_wait_for(WaitFor::message_on_stdout(ready_line()))
            // Only the voice port, to a free port of the host. Without a mapped port every
            // port of the image is published, ServerQuery too.
            .with_mapped_port(0, VOICE_PORT.udp())
            .with_env_var(license, "accept")
            .with_network((run, [SERVER_HOST]))
            .with_container_name(format!("{run}-{name}"))
            .with_log_consumer(Prefixed(name.to_owned()))
            .with_startup_timeout(START_TIMEOUT)
            .start()
            .await
            .unwrap_or_else(|err| panic!("the {name} server did not start: {err}"))
    }

    /// Stops the server in `container` and starts it again, as an update of the server
    /// would, and waits until it takes connections again. The log of the first start is all
    /// testcontainers shows, so the log of the new start is followed here.
    pub(crate) async fn restart(self, container: &ContainerAsync<GenericImage>) {
        let name = self.name();
        container.stop().await.expect("the server stops");
        let stdout = text(container.stdout_to_vec().await.expect(READ_LOG));
        let stderr = text(container.stderr_to_vec().await.expect(READ_LOG));
        let before = stdout.matches(&ready_line()).count();
        container.start().await.expect("the server starts again");
        follow(name, container.stdout(true), stdout.lines().count());
        follow(name, container.stderr(true), stderr.lines().count());

        let deadline = time::Instant::now() + START_TIMEOUT;
        while text(container.stdout_to_vec().await.expect(READ_LOG))
            .matches(&ready_line())
            .count()
            <= before
        {
            if let Some(code) = container
                .exit_code()
                .await
                .expect("the state of the server can be read")
            {
                panic!("the {name} server stopped with code {code} after the restart");
            }
            assert!(
                time::Instant::now() < deadline,
                "the {name} server did not take connections again in {} s",
                START_TIMEOUT.as_secs()
            );
            time::sleep(POLL).await;
        }
    }
}

const READ_LOG: &str = "the log of the server can be read";

fn text(log: Vec<u8>) -> String {
    String::from_utf8_lossy(&log).into_owned()
}
