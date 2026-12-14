//! Config file model: sections, fields and their defaults.
//!
//! Missing fields fall back to `Default`, unknown keys are rejected.
//! Defaults must match `config.example.toml`.

use std::{
    num::{NonZeroU8, NonZeroUsize},
    path::PathBuf,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use url::Url;

use super::values::{Bitrate, Complexity, PlayerClient, Volume};
use crate::{
    secrets::Proxy,
    sources::{QueryType, parse_query},
    template::Template,
};

#[derive(Deserialize, Serialize, Default, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub teamspeak: TeamspeakConfig,
    pub audio: AudioConfig,
    pub events: EventsConfig,
    pub queue: QueueConfig,
    pub permissions: PermissionsConfig,
    pub sources: SourcesConfig,
    pub paths: PathsConfig,
    pub logging: LoggingConfig,
    pub fleet: FleetConfig,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TeamspeakConfig {
    /// Host, `host:port`, IP or server nickname, resolved by tsclientlib.
    pub address: String,
    /// May hold `{id}`, filled in for each bot when its config is read, see
    /// `bots::fill_texts`. Until then the text as written, braces included.
    pub nickname: String,
    /// May hold `{id}`, like `nickname`.
    pub description: String,
    /// Relative to `paths.state_dir`.
    pub identity_file: PathBuf,
    /// `None` uses the server's default channel.
    pub home_channel: Option<ChannelRef>,
    /// An image the bot shows as its avatar. `None` clears the avatar.
    pub avatar: Option<PathBuf>,
}

impl Default for TeamspeakConfig {
    fn default() -> Self {
        Self {
            address: "localhost".into(),
            nickname: "MusicBot".into(),
            description: "Exemplary description".into(),
            identity_file: "identity.toml".into(),
            home_channel: None,
            avatar: None,
        }
    }
}

/// Channel ID or name/path ("Parent/Channel").
#[derive(Deserialize, Serialize, Debug, Clone, Eq, PartialEq)]
#[serde(untagged)]
pub enum ChannelRef {
    Id(u64),
    Name(String),
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub bitrate: Bitrate,
    pub complexity: Complexity,
    /// Gathered before the bot starts speaking, from silence or after the buffer ran dry.
    #[serde(with = "crate::config::duration")]
    pub start_buffer: Duration,
    #[serde(with = "crate::config::duration")]
    pub max_buffer: Duration,
    pub default_volume: Volume,
    pub max_volume: Volume,
    /// Release the stream after being paused this long.
    #[serde(with = "crate::config::duration")]
    pub pause_release_after: Duration,
}

impl Default for AudioConfig {
    fn default() -> Self {
        // Checked when compiling: a value out of its limits fails the build, not the bot.
        Self {
            bitrate: const { Bitrate::new(96).unwrap() },
            complexity: const { Complexity::new(10).unwrap() },
            start_buffer: Duration::from_secs(3),
            max_buffer: Duration::from_secs(15),
            default_volume: const { Volume::new(50).unwrap() },
            max_volume: const { Volume::new(100).unwrap() },
            pause_release_after: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct EventsConfig {
    /// The bot connected to the server, `delay` after the channel list arrived. Also after
    /// a reconnect, the server forgets the description then.
    pub on_connect: Event,
    pub on_disconnect: DisconnectEvent,
    /// Nothing played for `delay` away from home (pause counts as idle).
    pub on_idle: Event,
    /// The bot alone in its channel for `delay`, away from home.
    pub on_alone: Event,
    /// Someone is in the bot's channel and nothing plays, after `delay`.
    pub on_party: Event,
    /// A song from the queue started. Its texts may use `{song}`, `{artist}`, `{track}` and
    /// `{source}`. It cannot have a `sound`, the song already plays.
    pub on_song_start: Event,
}

impl EventsConfig {
    /// The event of `trigger`, also in a config that is not running yet.
    pub fn event(&self, trigger: Trigger) -> &Event {
        match trigger {
            Trigger::Connect => &self.on_connect,
            Trigger::Idle => &self.on_idle,
            Trigger::Alone => &self.on_alone,
            Trigger::Party => &self.on_party,
            Trigger::SongStart => &self.on_song_start,
        }
    }

    pub fn event_mut(&mut self, trigger: Trigger) -> &mut Event {
        match trigger {
            Trigger::Connect => &mut self.on_connect,
            Trigger::Idle => &mut self.on_idle,
            Trigger::Alone => &mut self.on_alone,
            Trigger::Party => &mut self.on_party,
            Trigger::SongStart => &mut self.on_song_start,
        }
    }
}

/// What fired an event. Each has its own actions in the config, the conditions differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// The bot connected or reconnected, after `on_connect.delay`.
    Connect,
    /// Nothing played for `on_idle.delay`, away from home.
    Idle,
    /// Nobody else in the channel for `on_alone.delay`, away from home.
    Alone,
    /// Someone is in the channel and nothing plays, after `on_party.delay`.
    Party,
    /// A song from the queue started, after `on_song_start.delay`.
    SongStart,
}

impl Trigger {
    pub const ALL: [Trigger; 5] = [
        Trigger::Connect,
        Trigger::Idle,
        Trigger::Alone,
        Trigger::Party,
        Trigger::SongStart,
    ];

    /// The section in the config, `[events.<name>]`.
    pub fn name(self) -> &'static str {
        match self {
            Trigger::Connect => "on_connect",
            Trigger::Idle => "on_idle",
            Trigger::Alone => "on_alone",
            Trigger::Party => "on_party",
            Trigger::SongStart => "on_song_start",
        }
    }
}

/// Used for a missing `[events.*]` section. A written section has only the actions it lists.
impl Default for EventsConfig {
    fn default() -> Self {
        let back_home = |delay| Event {
            delay,
            move_to: Some(Destination::Home),
            ..Event::default()
        };
        Self {
            on_connect: Event::default(),
            on_disconnect: DisconnectEvent::default(),
            on_idle: back_home(Duration::from_secs(10 * 60)),
            on_alone: back_home(Duration::from_secs(60)),
            on_party: Event::default(),
            on_song_start: Event::default(),
        }
    }
}

/// Bot disconnects on shutdown. After that nothing can be done, so it has no actions,
/// only the reason users see.
#[derive(Deserialize, Serialize, Default, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DisconnectEvent {
    /// May hold `{id}`, like `TeamspeakConfig::nickname`.
    pub message: Option<String>,
}

/// What an event does, `delay` after its condition is met. Every action is optional, they
/// run in this order: `set_volume`, `message` and `avatar`, `sound` (to its end), then
/// `move_to`, `description` and `nickname`. A fixed order, not the order in the file: TOML
/// gives keys no order. Validation rejects a zero `delay` where it would make the bot
/// leave at once. `description` and `nickname` may use `{default}`, the value from
/// `[teamspeak]`, and every text `{id}`, the number of the bot.
#[derive(Deserialize, Serialize, Default, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Event {
    #[serde(with = "crate::config::duration")]
    pub delay: Duration,
    /// Like `!volume`, first, so the sound of the event plays with it already.
    pub set_volume: Option<EventVolume>,
    /// Channel message, sent as written (BBCode included).
    pub message: Option<Template>,
    /// Only in `on_song_start`, validation refuses it elsewhere.
    pub avatar: Option<EventAvatar>,
    /// Played outside the queue to its end, the remaining actions wait for it.
    pub sound: Option<Sound>,
    pub move_to: Option<Destination>,
    pub description: Option<Template>,
    pub nickname: Option<Template>,
}

/// The `avatar` of an event. `"song"`: the picture of the song (its cover, thumbnail or
/// the logo of its station) is the bot's avatar until the music ends, then
/// `teamspeak.avatar` is again. A song without a picture shows `teamspeak.avatar`.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EventAvatar {
    Song,
}

/// The `sound` of an event: a file, or a link the bot looks up once after starting.
/// Written as one string, a link is told from a path the same way `!play` does it.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(from = "String", into = "String")]
pub enum Sound {
    /// Relative to the config folder or absolute, anywhere on the disk: the config is
    /// written by the admin, not by people on the chat.
    File(PathBuf),
    Link(Url),
}

impl From<String> for Sound {
    fn from(text: String) -> Self {
        let text = text.trim();
        match parse_query(text) {
            QueryType::Link(url) => Sound::Link(url),
            QueryType::Phrase(_) => Sound::File(text.into()),
        }
    }
}

impl From<Sound> for String {
    fn from(sound: Sound) -> Self {
        match sound {
            Sound::File(path) => path.to_string_lossy().into_owned(),
            Sound::Link(url) => url.into(),
        }
    }
}

/// The `set_volume` of an event: `set_volume = 30`, or `set_volume = "{default}"` for
/// `audio.default_volume`.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(try_from = "VolumeValue", into = "VolumeValue")]
pub enum EventVolume {
    Default,
    Set(Volume),
}

/// `EventVolume` as written. Any integer, so a value over 255 gets the same error as 101.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum VolumeValue {
    Percent(i64),
    Text(String),
}

const DEFAULT_VOLUME: &str = "{default}";

impl TryFrom<VolumeValue> for EventVolume {
    type Error = String;

    fn try_from(value: VolumeValue) -> Result<Self, Self::Error> {
        let invalid = || format!("must be 0-{} or \"{DEFAULT_VOLUME}\"", Volume::MAX);
        match value {
            VolumeValue::Text(text) if text == DEFAULT_VOLUME => Ok(Self::Default),
            VolumeValue::Text(_) => Err(invalid()),
            VolumeValue::Percent(percent) => u8::try_from(percent)
                .ok()
                .and_then(Volume::new)
                .map(Self::Set)
                .ok_or_else(invalid),
        }
    }
}

impl From<EventVolume> for VolumeValue {
    fn from(volume: EventVolume) -> Self {
        match volume {
            EventVolume::Default => Self::Text(DEFAULT_VOLUME.to_owned()),
            EventVolume::Set(volume) => Self::Percent(volume.get().into()),
        }
    }
}

/// Where an event moves the bot: `move_to = "home"` or `move_to = { channel = 22 }`.
#[derive(Deserialize, Serialize, Debug, Clone, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Destination {
    Home,
    Channel(ChannelRef),
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct QueueConfig {
    /// `None` = unlimited.
    pub max_len: Option<NonZeroUsize>,
    /// Entries per page in `!queue`, at most 30: a page is one chat message.
    pub show_page_size: NonZeroUsize,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            max_len: None,
            // Checked when compiling, like the defaults of `AudioConfig`.
            show_page_size: const { NonZeroUsize::new(15).unwrap() },
        }
    }
}

/// Roles come from server groups. Everyone else in the bot's channel is a user.
/// Dragging the bot and joining channels are left to the server permissions.
/// Both lists are empty by default, group names differ from server to server.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct PermissionsConfig {
    /// May use `!config` and summon the bot while it is busy elsewhere.
    pub admin_groups: Vec<GroupRef>,
    /// May not control or summon the bot. Admin takes precedence.
    pub blocked_groups: Vec<GroupRef>,
    /// `admin_groups` of the config file, also when the file of the bot has its own. They
    /// are admins of every bot, and only they may change a key shared by all bots, or a key
    /// for all bots. Not a key of the file, `ConfigLocation` fills it in.
    #[serde(skip)]
    pub fleet_admin_groups: Vec<GroupRef>,
}

/// Server group ID or name (case-insensitive).
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum GroupRef {
    Id(u64),
    Name(String),
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SourcesConfig {
    /// Source used for search phrases.
    pub default: SourceKind,
    /// The most tracks one playlist link adds, the rest of the playlist is left out.
    pub max_playlist_len: NonZeroUsize,
    /// How many lookups of `!play`, `!search` and `!pick` run at the same time in all bots
    /// together, the rest wait their turn.
    /// Each one is a `yt-dlp` process, so this bounds the memory a burst of commands takes.
    pub max_parallel_lookups: NonZeroUsize,
    /// How many results `!search` lists, all in one chat message.
    pub search_results: NonZeroUsize,
    pub youtube: YoutubeConfig,
    pub local: LocalConfig,
}

impl Default for SourcesConfig {
    fn default() -> Self {
        Self {
            default: SourceKind::default(),
            max_playlist_len: const { NonZeroUsize::new(500).unwrap() },
            max_parallel_lookups: const { NonZeroUsize::new(2).unwrap() },
            search_results: const { NonZeroUsize::new(5).unwrap() },
            youtube: YoutubeConfig::default(),
            local: LocalConfig::default(),
        }
    }
}

#[derive(Deserialize, Serialize, Default, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    #[default]
    Youtube,
    Soundcloud,
    Local,
    /// Only for links, it has no search: never a default source, `--source twitch` says
    /// so.
    #[serde(skip)]
    Twitch,
    /// Links, and `--source radio` to find a station by its name. Never a default source:
    /// a phrase without `--source` looks for a song.
    #[serde(skip)]
    Radio,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct YoutubeConfig {
    /// YouTube clients tried first. If they fail, `yt-dlp` retries with its own defaults.
    /// Empty = `yt-dlp` always chooses.
    pub player_clients: Vec<PlayerClient>,
    /// Netscape cookies of a YouTube account, for runs with the `yt-dlp` default clients
    /// (the preferred ones do not take cookies). Must be private to the bot's user.
    /// `None` = no account.
    pub cookies_file: Option<PathBuf>,
    /// `[youtube] proxy` from `secrets.toml`, set after the secrets are loaded. Not a key
    /// of the config file, written there it is an unknown key.
    #[serde(skip)]
    pub proxy: Option<Proxy>,
}

impl Default for YoutubeConfig {
    fn default() -> Self {
        Self {
            // Needs no JS challenges, so audio starts in about 2 s instead of about 9 s.
            player_clients: vec![
                PlayerClient::new("visionos".into()).expect("visionos is a valid client name"),
            ],
            cookies_file: None,
            proxy: None,
        }
    }
}

#[derive(Deserialize, Serialize, Default, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct LocalConfig {
    /// `None` disables the local source.
    pub music_dir: Option<PathBuf>,
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PathsConfig {
    /// The identity of the bot.
    pub state_dir: PathBuf,
    /// Passwords and the proxy, must be `0600`. Ignored under systemd credentials.
    pub secrets_file: PathBuf,
    pub ffmpeg_path: PathBuf,
    /// Runs YouTube and SoundCloud.
    pub yt_dlp_path: PathBuf,
}

impl Default for PathsConfig {
    fn default() -> Self {
        Self {
            state_dir: "state".into(),
            secrets_file: "secrets.toml".into(),
            ffmpeg_path: "ffmpeg".into(),
            yt_dlp_path: "yt-dlp".into(),
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    /// Overridden by `RUST_LOG` and the CLI flag.
    pub level: LogLevel,
    /// How often the client sums up its audio statistics, logged at `debug` or at `warn`
    /// when something went wrong, see `teamspeak::metrics`.
    #[serde(with = "crate::config::duration")]
    pub metrics_interval: Duration,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            metrics_interval: Duration::from_secs(60),
        }
    }
}

/// The bots of this process. Each bot `botN` may have a file `bots/botN.toml` next to the
/// config, with its own values of the keys of `keys::Scope::Bot`.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FleetConfig {
    /// At most `validate::MAX_BOTS`.
    pub bots: NonZeroU8,
    /// How many free bots wait at home. The other free bots leave the server after
    /// `leave_after` and join again when a bot is taken. As many as `bots` or more keeps
    /// every bot on the server. At most `validate::MAX_BOTS`.
    pub ready: NonZeroU8,
    /// How long a free bot beyond `ready` stays at home before it leaves the server.
    #[serde(with = "crate::config::duration")]
    pub leave_after: Duration,
}

impl Default for FleetConfig {
    fn default() -> Self {
        Self {
            bots: NonZeroU8::MIN,
            ready: NonZeroU8::MIN,
            leave_after: Duration::from_secs(5 * 60),
        }
    }
}

/// `ValueEnum` lets `--log-level` use the same lowercase names as the config file.
#[derive(Deserialize, Serialize, Default, Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}
