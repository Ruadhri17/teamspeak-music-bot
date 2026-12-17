//! Music sources.
//!
//! - `TrackRef`: a song in the queue, resolved on `!play` and opened right before playing
//! - `resolve` and `open`: what every source does, the source chosen by its kind or by
//!   the `Location` of a track. A closed set of sources, so a `match`, not a trait.
//! - `search` and `pick`: the results of `!search` and the one `!pick` chooses
//! - `parse_query`: link or search phrase, links checked against each source allow-list of hosts
//! - `link_source`: the source a link belongs to, chosen by its host, radio for any other
//! - `lookup_changed`: whether a new config changes how a link is looked up
//! - `music_dir`: the folder of the local source, used for lookups and for opening tracks
//! - `yt_dlp`: the runner of YouTube, SoundCloud and Twitch
//! - `radio`: streams the bot fetches itself, from public addresses only, and stations
//!   found by their names in TuneIn and Radio Browser
//! - `cookies`: the YouTube cookies, a private copy for each `yt-dlp` run

mod choice;
pub mod cookies;
pub mod local;
pub mod radio;
pub mod soundcloud;
pub mod twitch;
pub mod youtube;
mod yt_dlp;

#[cfg(test)]
pub(crate) use yt_dlp::use_real_timeouts as use_real_yt_dlp_timeouts;

use std::{
    borrow::Cow,
    fs::File,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::Duration,
};

pub use choice::{Choice, Pick, cannot_search, pick, search};
use soundcloud::{TrackId, TrackPage};
use tracing::warn;
use url::Url;
use youtube::VideoId;

use crate::{
    audio::AudioInput,
    config::{Config, SourceKind, SourcesConfig},
    process::Stopper,
};

/// A song in the queue or playing. Holds no open file or stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRef {
    pub location: Location,
    /// The name of the track alone when `artist` is known, otherwise the whole title as
    /// the source gives it, which often holds the artist too.
    pub title: String,
    /// The performers, joined with `, `, when the source knows them.
    pub artist: Option<String>,
    /// How long it plays, when the source knows. A live stream and a local file have none.
    pub duration: Option<Duration>,
    /// A picture of the song for the avatar: its cover, its thumbnail or the logo of its
    /// station. An `http` or `https` link from the source, never shown, see `picture_link`.
    pub picture: Option<Url>,
}

impl TrackRef {
    /// How the song is shown: `!current`, `!queue` and `{song}` in events.
    /// `artist - title` when the artist is known, otherwise the title.
    pub fn display_name(&self) -> Cow<'_, str> {
        match &self.artist {
            Some(artist) => Cow::Owned(format!("{artist} - {}", self.title)),
            None => Cow::Borrowed(&self.title),
        }
    }
}

/// The longest link of a picture kept, in bytes.
const MAX_PICTURE_LINK: usize = 2048;

/// The link of a picture as a source gives it: `http` or `https`, not too long. `None`
/// for anything else. The bot fetches it only from a public address, like a radio.
fn picture_link(text: &str) -> Option<Url> {
    let url = Url::parse(text.trim()).ok()?;
    let usable = matches!(url.scheme(), "http" | "https") && url.as_str().len() <= MAX_PICTURE_LINK;
    usable.then_some(url)
}

/// What a lookup found: one track, or the tracks of a playlist in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Never empty, except at the end of a lookup that sent parts to its `Early`.
    pub tracks: Vec<TrackRef>,
    /// `Some` when the query was a playlist.
    pub playlist: Option<Playlist>,
}

impl Found {
    pub fn track(track: TrackRef) -> Self {
        Self {
            tracks: vec![track],
            playlist: None,
        }
    }
}

/// Takes the tracks a long lookup has ready before it ends, in order: they can play
/// while it reads the rest. The tracks it returns come after them. Without one, a lookup
/// returns all its tracks at its end.
pub type Early<'a> = &'a (dyn Fn(Found) + Sync);

/// A playlist the tracks of a `Found` come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub title: String,
    /// Videos in the whole playlist, also those over `max_playlist_len`. `None` when unknown.
    pub total: Option<usize>,
}

/// Where a track comes from, one variant per source with its own identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// Relative to `music_dir`, checked again when opened.
    Local(PathBuf),
    /// Any file on the disk. Only from the config (event sounds), never from the chat,
    /// which is limited to `Local`.
    File(PathBuf),

    Youtube {
        id: VideoId,
        /// What its lookup found, the stream starts from it. `None` when the lookup gave no
        /// formats to start from, see `youtube::Prefetched`.
        prefetched: Option<youtube::Prefetched>,
    },
    Soundcloud {
        /// What plays, it stays the same when the track is renamed.
        id: TrackId,
        /// For a link on the chat, `None` when `yt-dlp` did not give it.
        page: Option<TrackPage>,
    },
    Twitch(twitch::Target),
    Radio(radio::Station),
}

impl Location {
    /// The source for `{source}` in events.
    pub fn source_name(&self) -> &'static str {
        match self {
            Location::Local(_) => "local file",
            Location::File(_) => "file",
            Location::Youtube { .. } => "YouTube",
            Location::Soundcloud { .. } => "SoundCloud",
            Location::Twitch(_) => "Twitch",
            Location::Radio(_) => "radio",
        }
    }

    /// A live Twitch channel or a radio, it has no end the bot knows of. A YouTube live
    /// stream is not told apart yet.
    pub fn is_live(&self) -> bool {
        matches!(
            self,
            Location::Twitch(twitch::Target::Channel(_)) | Location::Radio(_)
        )
    }

    /// The page of the song on its site, for a link on the chat. Safe in BBCode, it holds
    /// no brackets or spaces, a station gives its own and the bot checks it. `None` for
    /// files, a SoundCloud track without its page and a station that gives none. Never
    /// the stream of a station.
    pub fn page(&self) -> Option<String> {
        match self {
            Location::Youtube { id, .. } => Some(id.url()),
            Location::Soundcloud { page, .. } => page.as_ref().map(|page| page.as_str().to_owned()),
            Location::Twitch(target) => Some(target.url()),
            Location::Radio(station) => station.page().map(str::to_owned),
            Location::Local(_) | Location::File(_) => None,
        }
    }
}

/// What a search phrase looks for. Links carry their own type.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SearchKind {
    #[default]
    Track,
    /// The whole album, in its original order.
    Album,
    /// A public playlist, in its original order.
    Playlist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryType {
    Link(Url),
    Phrase(String),
}

/// Tells a link from a search phrase. Expects trimmed text with BBCode already removed.
///
/// A link without a scheme only counts for a known host.
/// A link with a scheme stays a link even for an unknown host, it goes to the radio.
pub fn parse_query(query: &str) -> QueryType {
    if query.contains(char::is_whitespace) {
        return QueryType::Phrase(query.to_owned());
    }
    let url = match Url::parse(query) {
        Ok(url) => Some(url).filter(|url| matches!(url.scheme(), "http" | "https")),
        Err(url::ParseError::RelativeUrlWithoutBase) => Url::parse(&format!("https://{query}"))
            .ok()
            .filter(|url| service(url).is_some()),
        Err(_) => None,
    };
    match url {
        Some(url) => QueryType::Link(url),
        None => QueryType::Phrase(query.to_owned()),
    }
}

/// The message of `err` for the chat. Its cause (why `yt-dlp` did not start, what the JSON
/// lacked, why the music directory cannot be read) is left out of the message, so it goes
/// to the log here, nothing else would show it. Not for radio errors: their causes may
/// hold the address of a stream, the radio logs its own.
fn told(err: &dyn std::error::Error) -> String {
    if let Some(line) = logged_cause(err) {
        warn!("{line}");
    }
    err.to_string()
}

/// The log line of `err` with its cause. Of a JSON error only where it broke: its message
/// may quote a value of the output. An error the bot made up itself has no place in it.
fn logged_cause(err: &dyn std::error::Error) -> Option<String> {
    let cause = err.source()?;
    Some(match cause.downcast_ref::<serde_json::Error>() {
        Some(json) if json.line() == 0 => format!("{err}: unexpected yt-dlp output"),
        Some(json) => format!(
            "{err}: unexpected yt-dlp output ({:?} error at line {} column {})",
            json.classify(),
            json.line(),
            json.column()
        ),
        None => format!("{err}: {cause}"),
    })
}

/// The folder of the local source. `None` in the config means the source is disabled,
/// the error is safe to show on the chat.
pub fn music_dir(sources: &SourcesConfig) -> Result<&Path, String> {
    sources
        .local
        .music_dir
        .as_deref()
        .ok_or_else(|| "the local source is disabled".to_string())
}

/// The source a link belongs to by its host, compared exactly. A host no service knows
/// is a radio.
pub fn link_source(url: &Url) -> SourceKind {
    service(url).unwrap_or(SourceKind::Radio)
}

/// The service with the host of `url` on its allow-list.
fn service(url: &Url) -> Option<SourceKind> {
    let host = url.host_str()?;
    if youtube::HOSTS.contains(&host) {
        Some(SourceKind::Youtube)
    } else if soundcloud::HOSTS.contains(&host) {
        Some(SourceKind::Soundcloud)
    } else if twitch::HOSTS.contains(&host) {
        Some(SourceKind::Twitch)
    } else {
        None
    }
}

/// Whether looking up the link `url` runs with other settings under `new` than under
/// `old`, see `resolve`. YouTube runs `yt-dlp` with all its settings, SoundCloud and
/// Twitch only take its path. A radio takes no settings.
pub fn lookup_changed(old: &Config, new: &Config, url: &Url) -> bool {
    let yt_dlp_changed = old.paths.yt_dlp_path != new.paths.yt_dlp_path;
    match link_source(url) {
        SourceKind::Youtube => yt_dlp_changed || old.sources.youtube != new.sources.youtube,
        SourceKind::Soundcloud | SourceKind::Twitch => yt_dlp_changed,
        SourceKind::Local | SourceKind::Radio => false,
    }
}

/// Turns a query into a track, or the tracks of an album or a playlist, at most
/// `max_playlist_len` of them. A link goes to its service, a phrase to `source`
/// (`--source`). Without either, `sources.default`. `Err` is safe to show on the chat.
pub async fn resolve(
    config: &Config,
    query: &QueryType,
    kind: SearchKind,
    source: Option<SourceKind>,
    max_playlist_len: NonZeroUsize,
    early: Option<Early<'_>>,
) -> Result<Found, String> {
    let source = match query {
        QueryType::Link(url) => Some(link_source(url)),
        QueryType::Phrase(_) => source,
    };
    let sources = &config.sources;
    let yt_dlp = &config.paths.yt_dlp_path;
    match source.unwrap_or(sources.default) {
        SourceKind::Youtube => youtube::resolve(
            yt_dlp,
            &sources.youtube,
            query,
            kind,
            max_playlist_len,
            early,
        )
        .await
        .map_err(|err| told(&err)),
        SourceKind::Soundcloud => soundcloud::resolve(yt_dlp, query, kind, max_playlist_len, early)
            .await
            .map_err(|err| told(&err)),
        SourceKind::Twitch => twitch::resolve(yt_dlp, query)
            .await
            .map_err(|err| told(&err)),
        SourceKind::Radio => radio::resolve(query, kind, config.audio.bitrate)
            .await
            .map_err(|err| err.to_string()),
        SourceKind::Local => match query {
            // TODO: an album is a subdirectory of `music_dir`.
            QueryType::Phrase(_) if kind != SearchKind::Track => {
                Err("the local source has no albums or playlists yet".to_string())
            }
            QueryType::Phrase(path) => {
                let track = local::resolve(music_dir(sources)?, path).map_err(|err| told(&err))?;
                Ok(Found::track(track))
            }
            QueryType::Link(_) => Err("the local source takes a path, not a link".to_string()),
        },
    }
}

/// A track opened to play.
pub struct Opened {
    pub input: AudioInput,
    /// What a radio says it plays now, `None` for other sources.
    pub now_playing: Option<radio::NowPlaying>,
}

impl From<AudioInput> for Opened {
    fn from(input: AudioInput) -> Self {
        Self {
            input,
            now_playing: None,
        }
    }
}

/// Opens a track right before playing it. Processes and tasks it starts are stopped by
/// `stop`. `Err` is safe to show on the chat, except for a `File`: only event sounds from
/// the config are files, their errors go to the log, where the path helps the admin.
pub fn open(config: &Config, location: &Location, stop: &Stopper) -> Result<Opened, String> {
    let sources = &config.sources;
    let yt_dlp = &config.paths.yt_dlp_path;
    let input = match location {
        Location::Local(path) => local::open(music_dir(sources)?, path).map_err(|err| told(&err)),
        Location::Youtube { id, prefetched } => {
            youtube::open(yt_dlp, &sources.youtube, id, prefetched.as_ref(), stop)
                .map_err(|err| told(&err))
        }
        Location::Soundcloud { id, .. } => {
            soundcloud::open(yt_dlp, *id, stop).map_err(|err| told(&err))
        }
        Location::Twitch(target) => twitch::open(yt_dlp, target, stop).map_err(|err| told(&err)),
        Location::File(path) => File::open(path)
            .map(AudioInput::File)
            .map_err(|err| format!("cannot open {}: {err}", path.display())),
        Location::Radio(station) => {
            let (input, now_playing) =
                radio::open(station, config.audio.bitrate, stop).map_err(|err| err.to_string())?;
            return Ok(Opened {
                input,
                now_playing: Some(now_playing),
            });
        }
    };
    input.map(Opened::from)
}

#[cfg(test)]
pub(crate) mod tests;
