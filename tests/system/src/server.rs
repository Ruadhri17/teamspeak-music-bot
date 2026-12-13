use testcontainers::{
    ContainerAsync, GenericImage, ImageExt,
    core::{IntoContainerPort, WaitFor},
    runners::AsyncRunner,
};

use crate::{START_TIMEOUT, logs::Prefixed};

/// The port of the server inside its container. The host gets a free one mapped to it.
pub(crate) const VOICE_PORT: u16 = 9987;

/// A TeamSpeak server the tests run against. The images are the ones of
/// dev/docker-compose.yml, keep them in step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Server {
    Ts3,
    Ts6,
}

impl Server {
    /// A fresh server in a container of its own, once it takes connections.
    pub(crate) async fn start(self, run: &str) -> ContainerAsync<GenericImage> {
        let (image, tag, name) = match self {
            Self::Ts3 => ("teamspeak", "3.13.8", "ts3"),
            Self::Ts6 => ("teamspeaksystems/teamspeak6-server", "6.0.0-beta15", "ts6"),
        };
        // Both log this line once the voice port is open, the file transfer port has its
        // own.
        let request = GenericImage::new(image, tag)
            .with_exposed_port(VOICE_PORT.udp())
            .with_wait_for(WaitFor::message_on_stdout(format!(
                "listening on 0.0.0.0:{VOICE_PORT}"
            )))
            .with_container_name(format!("tsmusic-test-{run}-{name}"))
            .with_log_consumer(Prefixed(name.to_owned()))
            .with_startup_timeout(START_TIMEOUT);
        let request = match self {
            Self::Ts3 => request.with_env_var("TS3SERVER_LICENSE", "accept"),
            Self::Ts6 => request.with_env_var("TSSERVER_LICENSE_ACCEPTED", "accept"),
        };
        request
            .start()
            .await
            .unwrap_or_else(|err| panic!("the {name} server did not start: {err}"))
    }
}
