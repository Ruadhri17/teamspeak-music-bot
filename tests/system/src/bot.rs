use std::env;

use testcontainers::{ContainerAsync, GenericImage, ImageExt, core::WaitFor, runners::AsyncRunner};

use crate::{
    START_TIMEOUT,
    logs::Prefixed,
    server::{SERVER_HOST, VOICE_PORT},
};

/// The bot image of this run, `name:tag`. `just system-test` builds it from the bot of the
/// working tree with a tag of its own, so runs from other trees at the same time do not
/// swap the bot under each other.
const IMAGE_VARIABLE: &str = "TSMUSIC_TEST_IMAGE";

/// The folder of local songs in the image, see tests/images/bot.Dockerfile.
const MUSIC_DIR: &str = "/bot/music";

/// An image in the bot image, for the bots with an avatar.
pub(crate) const AVATAR: &str = "/bot/avatar.png";

/// A file in the bot image that is no image.
pub(crate) const NOT_AN_IMAGE: &str = "/bot/music/broken.flac";

/// What a bot service has besides the usual.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Extra {
    Nothing,
    /// The bots show the file at this path in the bot image.
    Avatar(&'static str),
}

/// A bot the test talks to, known by its nickname. The container it runs in belongs to the
/// stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bot {
    nickname: String,
}

impl Bot {
    pub fn nickname(&self) -> &str {
        &self.nickname
    }
}

/// Starts one bot service with `N` bots, all on the server at once, in a container on the
/// network `run`, called after `run` and `label`, which also marks its logs. The bots reach
/// the server by its name, as they would a real one. Returns once the first bot found its
/// home channel on the server. The first bot is called `nickname`, the others get their
/// number after it, as the bot names them.
pub(crate) async fn start<const N: usize>(
    run: &str,
    label: &str,
    nickname: &str,
    extra: Extra,
) -> (ContainerAsync<GenericImage>, [Bot; N]) {
    let image = env::var(IMAGE_VARIABLE).unwrap_or_else(|_| {
        panic!("{IMAGE_VARIABLE} is not set, run the system tests with `just system-test`")
    });
    let (name, tag) = image
        .rsplit_once(':')
        .unwrap_or_else(|| panic!("{IMAGE_VARIABLE} is not name:tag but {image}"));
    let avatar = match extra {
        Extra::Nothing => String::new(),
        Extra::Avatar(path) => format!("avatar = \"{path}\"\n"),
    };
    // The description is empty as a fresh server does not let guests set it.
    let config = format!(
        "[teamspeak]\n\
         address = \"{SERVER_HOST}:{VOICE_PORT}\"\n\
         nickname = \"{nickname}\"\n\
         description = \"\"\n\
         {avatar}\
         \n\
         [paths]\n\
         state_dir = \"/bot/state\"\n\
         \n\
         [sources]\n\
         default = \"local\"\n\
         \n\
         [sources.local]\n\
         music_dir = \"{MUSIC_DIR}\"\n\
         \n\
         [fleet]\n\
         bots = {N}\n\
         ready = {N}\n"
    );
    let container = GenericImage::new(name, tag)
        // A bot that cannot start or reach the server fails here with its log, not later
        // as a bot nobody sees.
        .with_wait_for(WaitFor::message_on_either_std("home channel:"))
        .with_copy_to("/bot/config.toml", config.into_bytes())
        .with_network(run)
        .with_container_name(format!("{run}-{label}"))
        .with_log_consumer(Prefixed(label.to_owned()))
        .with_startup_timeout(START_TIMEOUT)
        .start()
        .await
        .unwrap_or_else(|err| panic!("the bot {label} did not start: {err}"));
    let bots = std::array::from_fn(|index| Bot {
        nickname: match index {
            0 => nickname.to_owned(),
            _ => format!("{nickname} {}", index + 1),
        },
    });
    (container, bots)
}
