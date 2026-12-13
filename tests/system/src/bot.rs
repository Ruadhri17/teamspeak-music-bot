use std::net::IpAddr;

use testcontainers::{ContainerAsync, GenericImage, ImageExt, runners::AsyncRunner};

use crate::{START_TIMEOUT, logs::Prefixed, server::VOICE_PORT};

/// The image `just system-test` builds from the bot of the working tree.
const IMAGE: &str = "tsmusic-test-bot";

/// The bot in a container of its own, connected to the server of its stack. The container
/// goes away with it.
pub struct Bot {
    nickname: String,
    _container: ContainerAsync<GenericImage>,
}

impl Bot {
    /// Starts the bot. It is on the server once a listener sees it, see
    /// `Listener::wait_for`.
    pub(crate) async fn start(run: &str, server: IpAddr, nickname: &str) -> Self {
        // A fresh server does not let guests set their description.
        let config = format!(
            "[teamspeak]\n\
             address = \"{server}:{VOICE_PORT}\"\n\
             nickname = \"{nickname}\"\n\
             description = \"\"\n\
             \n\
             [paths]\n\
             state_dir = \"/bot/state\"\n"
        );
        let container = GenericImage::new(IMAGE, "latest")
            .with_copy_to("/bot/config.toml", config.into_bytes())
            .with_container_name(format!("tsmusic-test-{run}-bot"))
            .with_log_consumer(Prefixed("bot".to_owned()))
            .with_startup_timeout(START_TIMEOUT)
            .start()
            .await
            .unwrap_or_else(|err| {
                panic!("the bot did not start, `just system-test` builds its image: {err}")
            });
        Self {
            nickname: nickname.to_owned(),
            _container: container,
        }
    }

    pub fn nickname(&self) -> &str {
        &self.nickname
    }
}
