//! `radio` source: internet radio streams (Icecast, Shoutcast) by their links. The bot
//! fetches them itself over HTTP, no helper program runs.
//!
//! - Any `http` or `https` link of a host no other source knows comes here.
//! - A link may point to the stream or to a `.pls` or `.m3u` playlist of it, the first
//!   stream of the playlist that answers plays.
//! - TODO: HLS (`.m3u8`), it is refused for now.
//! - Links come from anyone on the chat, so only public addresses that are not the bot's
//!   own are reached, see `reachable`. A link to the network of the bot (a router page, a
//!   local service, a service of its own host) is refused, also after a redirect.
//! - A link may hold a token (`?token=`). Only the host of a link reaches the log, its
//!   path and query never do, and the chat links to the page of the station instead.
//! - The song the station plays now comes from the ICY metadata of the stream
//!   (`StreamTitle`), when the station sends it, see `NowPlaying`.
//! - A stream plays until the station ends it or the connection drops, then the queue
//!   moves on. A stream not heard for `UNHEARD` (a pause) is let go, and fetched again
//!   when it is heard again, see `send_stream`.
//! - A search phrase finds a station by its name in Radio Browser, a public database of
//!   stations, see `search`. Its links come from anyone who adds a station there, so they
//!   are checked like links on the chat.

use std::{
    error::Error,
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use reqwest::{
    Client, Response, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, LOCATION},
    redirect,
};
use serde::Deserialize;
use tokio::{
    runtime::Handle,
    sync::mpsc::{self, error::TrySendError},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, warn};
use url::{Host, Url};

use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{Found, Location, QueryType, SearchKind, TrackRef},
};

/// How long a connection may take, TLS included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the answer to a request may take once connected.
const ANSWER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(15)
};
/// How long a whole lookup may take, playlist and redirects included. Results of the
/// lookups keep the order of the commands, a lookup that never ends would hold back
/// every later one.
const LOOKUP_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(30)
};
/// How long a stream may send nothing before it counts as dropped. A stream sends all
/// the time, a few seconds of silence are still bytes.
const READ_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(20)
};
const MAX_REDIRECTS: usize = 5;
/// A playlist of a station is a few lines, a bigger one is not a playlist.
const MAX_PLAYLIST: usize = 64 * 1024;
/// Streams of a playlist tried in turn, a station lists a few mirrors.
const MAX_ENTRIES: usize = 5;
/// Chunks of a stream between the download and ffmpeg, a few seconds of audio. Room
/// for the burst a station sends when a listener connects.
const CHUNKS: usize = 64;
/// A station sends in real time, after the burst on connecting. A link that sends faster
/// is a file, and reading it at full speed would only take the network and the CPU of
/// the audio. 4 Mbit/s is far above any radio.
const MAX_BURST: usize = 2 * 1024 * 1024;
const MAX_RATE: usize = 512 * 1024;
/// Bytes of audio between two metadata blocks. Stations send about 16 KB, a much bigger
/// number is not ICY.
const MAX_METAINT: usize = 1024 * 1024;
/// The longest station name or song title kept, in characters.
const MAX_TEXT: usize = 200;
/// The longest page of a station kept, in bytes, it goes into a chat message.
const MAX_PAGE: usize = 256;
const USER_AGENT: &str = concat!("tsmusic/", env!("CARGO_PKG_VERSION"));
/// How long a stream may go unheard before the bot lets it go: ffmpeg reads nothing while
/// the bot is paused. Counted from the last chunk that got into the channel, once the
/// buffers of the bot are full. A station sends all the time, about 60 MB an hour at
/// 128 kbit/s.
const UNHEARD: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(30)
};
/// The search of Radio Browser. One name for all its servers, a server that refuses the
/// connection is skipped for the next, one that fails in another way fails the search.
/// Tests never reach it, a local address is refused.
const RADIO_BROWSER: &str = if cfg!(test) {
    "http://127.0.0.1:1"
} else {
    "https://all.api.radio-browser.info"
};
/// Stations a search asks for, the most played first.
const SEARCH_LIMIT: &str = "10";
/// Links of a search tried in turn, the next one plays when one does not answer.
const MAX_TRIES: usize = 3;
/// How long a link of a search may take. A search asks Radio Browser within
/// `ANSWER_TIMEOUT` and tries `MAX_TRIES` links, 45 s at most, so that every link gets
/// its turn.
const TRY_TIMEOUT: Duration = Duration::from_secs(LOOKUP_TIMEOUT.as_secs() / MAX_TRIES as u64);
/// Ten stations are a few KB, a bigger answer is not a search.
const MAX_SEARCH: usize = 256 * 1024;

/// The link of a stream. Holds its path and query, which may hold a token, so `Debug`
/// shows only its host and there is no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamUrl(Url);

impl StreamUrl {
    /// For the log.
    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }
}

impl fmt::Debug for StreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StreamUrl({})", self.host())
    }
}

/// A station in the queue: where its stream is, and the page it gives for itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Station {
    stream: StreamUrl,
    /// The homepage Radio Browser lists or the station gives (`icy-url`), never the
    /// stream. At most `MAX_PAGE` bytes, without brackets or spaces, so safe in a chat
    /// link.
    page: Option<Url>,
}

impl Station {
    pub fn page(&self) -> Option<&str> {
        self.page.as_ref().map(Url::as_str)
    }
}

/// What the station plays now, as its metadata says. Written by the download, read by
/// `!current`. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct NowPlaying(Arc<Mutex<Option<String>>>);

impl NowPlaying {
    pub fn get(&self) -> Option<String> {
        self.lock().clone()
    }

    fn set(&self, title: Option<String>) {
        *self.lock() = title;
    }

    /// Only a clone under the lock, a panic cannot leave it half written.
    fn lock(&self) -> MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Messages go to the chat, so they never contain a link or server output.
/// Details stay in `source()` for the log.
#[derive(Debug, thiserror::Error)]
pub enum RadioError {
    #[error("the radio search finds stations, not albums or playlists")]
    NoAlbums,
    #[error("no radio station found")]
    NoStation,
    #[error("the radio search is not available, try again later")]
    Search(#[source] Box<dyn Error + Send + Sync>),
    /// Why the last station failed, in the log. A link it holds was not the user's.
    #[error("none of the radio stations found plays now")]
    NotPlaying(#[source] Box<RadioError>),
    #[error("this link points to a private network")]
    Private,
    #[error("cannot reach the radio")]
    Connect(#[source] reqwest::Error),
    #[error("the radio did not answer in time")]
    Timeout,
    #[error("the radio answered with HTTP {0}")]
    Status(u16),
    #[error("the radio link redirects too many times")]
    Redirects,
    #[error("the radio link redirects somewhere the bot cannot follow")]
    BadRedirect,
    #[error("this link is not from a supported site or a radio stream")]
    NotStream,
    #[error("this link is an audio file, not a radio stream")]
    File,
    #[error("HLS radio streams are not supported yet")]
    Hls,
    #[error("the radio playlist has no stream")]
    EmptyPlaylist,
    #[error("the radio playlist points to another playlist")]
    NestedPlaylist,
    #[error("the radio sends metadata the bot cannot read")]
    BadMetadata,
    #[error("the radio stopped sending")]
    Stalled,
    #[error("the radio connection dropped")]
    Dropped(#[source] reqwest::Error),
    #[error("the radio ended its stream")]
    Ended,
    #[error("the radio cannot start here, see the log")]
    Setup,
}

impl RadioError {
    /// A failure of the station or the network, worth a warning. The others are links
    /// that are not a radio, said on the chat already.
    fn is_failure(&self) -> bool {
        matches!(
            self,
            RadioError::Connect(_)
                | RadioError::Timeout
                | RadioError::Status(_)
                | RadioError::Stalled
                | RadioError::Dropped(_)
                | RadioError::Ended
                | RadioError::Search(_)
                | RadioError::NotPlaying(_)
                | RadioError::Setup
        )
    }
}

/// Loopback ports of test servers, the only local addresses tests may reach.
#[cfg(test)]
pub(crate) static TEST_PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// Whether the bot may connect to `ip` on `port`, see `reachable`.
fn allowed(ip: IpAddr, port: u16) -> bool {
    reachable(ip, &own_addresses()) || test_server(ip, port)
}

#[cfg(not(test))]
fn test_server(_ip: IpAddr, _port: u16) -> bool {
    false
}

#[cfg(test)]
fn test_server(ip: IpAddr, port: u16) -> bool {
    ip.is_loopback() && TEST_PORTS.lock().unwrap().contains(&port)
}

/// A public address, not one of `own`.
pub(super) fn reachable(ip: IpAddr, own: &[IpAddr]) -> bool {
    is_public(ip) && !own.contains(&canonical(ip))
}

/// An IPv4 address mapped into IPv6 as the IPv4 address.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// The addresses the bot goes out from. A service of its host that listens on every
/// address is reached through them as from inside, past the firewall. Found by the route
/// to a documentation address: a UDP socket picks its source on `connect`, and nothing
/// is sent. A host with more public addresses keeps the others reachable.
pub(super) fn own_addresses() -> Vec<IpAddr> {
    [
        ("0.0.0.0:0", "198.51.100.1:9"),
        ("[::]:0", "[2001:db8::1]:9"),
    ]
    .into_iter()
    .filter_map(|(local, remote)| {
        let socket = UdpSocket::bind(local).ok()?;
        socket.connect(remote).ok()?;
        socket.local_addr().ok().map(|addr| canonical(addr.ip()))
    })
    .collect()
}

/// An `http` or `https` link.
fn is_web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// The scheme and an address in the link itself. A name is checked by `PublicOnly`
/// when it is resolved.
fn check(url: &Url) -> Result<(), RadioError> {
    if !is_web(url) {
        return Err(RadioError::BadRedirect);
    }
    let ip = match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        Some(Host::Domain(_)) => return Ok(()),
        None => return Err(RadioError::NotStream),
    };
    if allowed(ip, url.port_or_known_default().unwrap_or_default()) {
        Ok(())
    } else {
        Err(RadioError::Private)
    }
}

/// An address on the internet, not of the local network, the host itself or a range
/// kept for special use. An IPv6 address that carries an IPv4 one is judged by it.
pub(super) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let s = ip.segments();
            let v4 = |high: u16, low: u16| Ipv4Addr::from((u32::from(high) << 16) | u32::from(low));
            match s {
                // NAT64, an IPv4 address in the last 32 bits.
                [0x64, 0xff9b, 0, 0, 0, 0, high, low] => is_public_v4(v4(high, low)),
                // 6to4, an IPv4 address after the prefix.
                [0x2002, high, low, ..] => is_public_v4(v4(high, low)),
                // Teredo, benchmarking and others (2001::/23), documentation (2001:db8::/32).
                [0x2001, second, ..] => second >= 0x200 && second != 0xdb8,
                // Documentation (3fff::/20).
                [0x3fff, second, ..] => second >= 0x1000,
                // Global unicast is 2000::/3, everything else is local or special.
                [first, ..] => first & 0xe000 == 0x2000,
            }
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let special = a == 0
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_documentation()
        // Shared address space of carrier-grade NAT, 100.64.0.0/10.
        || (a == 100 && (64..128).contains(&b))
        // Protocol assignments, 192.0.0.0/24.
        || (a == 192 && b == 0 && c == 0)
        // Benchmarking, 198.18.0.0/15.
        || (a == 198 && (b == 18 || b == 19))
        // Multicast, reserved and broadcast.
        || a >= 224;
    !special
}

/// Resolves names only to addresses that are `reachable`. A name with only other
/// addresses fails with `Blocked`, so a name cannot lead where an address in the link
/// may not.
struct PublicOnly;

/// The name has no address the bot may reach.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the name has no public address")]
pub(super) struct Blocked;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let addrs: Addrs = Box::new(public_only(found, &own_addresses())?.into_iter());
            Ok(addrs)
        })
    }
}

/// The addresses of a name that are `reachable`, `Blocked` when there are none.
pub(super) fn public_only(
    found: impl IntoIterator<Item = SocketAddr>,
    own: &[IpAddr],
) -> Result<Vec<SocketAddr>, Blocked> {
    let public: Vec<SocketAddr> = found
        .into_iter()
        .filter(|addr| reachable(addr.ip(), own))
        .collect();
    if public.is_empty() {
        Err(Blocked)
    } else {
        Ok(public)
    }
}

/// One client for every radio: it loads the certificates of the system once. It
/// resolves through `PublicOnly`, follows no redirect itself (`get` checks each one) and
/// uses no proxy (a proxy would resolve names itself). Every request gets a new
/// connection: a server may close a kept one while the next request goes out.
static CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
    Client::builder()
        .dns_resolver(PublicOnly)
        .no_proxy()
        .pool_max_idle_per_host(0)
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http1_only()
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .inspect_err(|err| error!("the radio cannot start: {}", chain(err)))
        .ok()
});

fn client() -> Result<&'static Client, RadioError> {
    CLIENT.as_ref().ok_or(RadioError::Setup)
}

/// `GET`, with ICY metadata asked for when `icy`, following up to `MAX_REDIRECTS`
/// redirects. Each address is checked before it is reached. Gives a successful answer.
async fn get(client: &Client, url: &Url, icy: bool) -> Result<Response, RadioError> {
    let mut url = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        check(&url)?;
        let mut request = client.get(url.clone());
        if icy {
            request = request.header("Icy-MetaData", "1");
        }
        let request = request.send();
        let response = timeout(ANSWER_TIMEOUT, request)
            .await
            .map_err(|_| RadioError::Timeout)?
            .map_err(request_error)?;
        let status = response.status();
        if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
            let target = response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or(RadioError::BadRedirect)?;
            url = url.join(target).map_err(|_| RadioError::BadRedirect)?;
            debug!(
                "the radio redirects to {}",
                url.host_str().unwrap_or_default()
            );
            continue;
        }
        if !status.is_success() {
            return Err(RadioError::Status(status.as_u16()));
        }
        return Ok(response);
    }
    Err(RadioError::Redirects)
}

/// The error of a request without its link, `Private` when the name led nowhere allowed.
fn request_error(err: reqwest::Error) -> RadioError {
    if sources(&err).any(|err| err.is::<Blocked>()) {
        RadioError::Private
    } else if err.is_timeout() {
        RadioError::Timeout
    } else {
        RadioError::Connect(err.without_url())
    }
}

/// What an answer holds, told by its `Content-Type`, or by the end of the link when the
/// type says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Stream,
    Playlist(Format),
}

/// The format of a playlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Pls,
    M3u,
}

pub(super) fn kind(url: &Url, headers: &HeaderMap) -> Result<Kind, RadioError> {
    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match content_type.as_str() {
        "audio/x-scpls" | "application/pls+xml" => return Ok(Kind::Playlist(Format::Pls)),
        "audio/x-mpegurl"
        | "audio/mpegurl"
        | "application/x-mpegurl"
        | "application/vnd.apple.mpegurl" => return Ok(Kind::Playlist(Format::M3u)),
        _ => {}
    }
    let path = url.path().to_ascii_lowercase();
    let generic = matches!(
        content_type.as_str(),
        "" | "text/plain" | "application/octet-stream"
    );
    if generic && path.ends_with(".pls") {
        return Ok(Kind::Playlist(Format::Pls));
    }
    if generic && (path.ends_with(".m3u") || path.ends_with(".m3u8")) {
        return Ok(Kind::Playlist(Format::M3u));
    }
    let icy = headers.keys().any(|name| name.as_str().starts_with("icy-"));
    let audio = content_type.starts_with("audio/") || content_type == "application/ogg";
    if !audio && !icy {
        return Err(RadioError::NotStream);
    }
    // A stream never ends, so it has no length. A file has one.
    if !icy && headers.contains_key(CONTENT_LENGTH) {
        return Err(RadioError::File);
    }
    Ok(Kind::Stream)
}

/// The streams of a playlist in order, at most `MAX_ENTRIES`, relative ones read against
/// `base`. Only `http` and `https`.
pub(super) fn playlist_entries(
    text: &str,
    format: Format,
    base: &Url,
) -> Result<Vec<Url>, RadioError> {
    let text = text.trim_start_matches('\u{feff}');
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let entries: Vec<&str> = match format {
        Format::Pls => lines
            .filter_map(|line| line.split_once('='))
            .filter(|(key, _)| {
                key.trim()
                    .get(..4)
                    .is_some_and(|start| start.eq_ignore_ascii_case("file"))
            })
            .map(|(_, value)| value.trim())
            .collect(),
        Format::M3u => {
            if lines.clone().any(|line| line.starts_with("#EXT-X-")) {
                return Err(RadioError::Hls);
            }
            lines.filter(|line| !line.starts_with('#')).collect()
        }
    };
    let urls: Vec<Url> = entries
        .into_iter()
        .filter_map(|entry| base.join(entry).ok())
        .filter(is_web)
        .take(MAX_ENTRIES)
        .collect();
    if urls.is_empty() {
        Err(RadioError::EmptyPlaylist)
    } else {
        Ok(urls)
    }
}

/// The station of a link, or the one a search phrase finds, by the headers of its stream:
/// the stream itself is not read. A failure is logged with its causes and the host of the
/// link only.
pub async fn resolve(query: &QueryType, kind: SearchKind) -> Result<Found, RadioError> {
    let track = match query {
        QueryType::Link(url) => look_up(url).await,
        QueryType::Phrase(_) if kind != SearchKind::Track => Err(RadioError::NoAlbums),
        QueryType::Phrase(phrase) => look_for(phrase).await,
    };
    track.map(Found::track)
}

async fn look_for(phrase: &str) -> Result<TrackRef, RadioError> {
    let result = search(RADIO_BROWSER, phrase).await;
    match &result {
        Ok(track) => debug!("the radio search found {}", track.title),
        Err(err) if err.is_failure() => warn!("the radio search failed: {}", chain(err)),
        Err(err) => debug!("the radio search found no station: {}", chain(err)),
    }
    result
}

async fn look_up(url: &Url) -> Result<TrackRef, RadioError> {
    let host = url.host_str().unwrap_or_default();
    let result = timeout(LOOKUP_TIMEOUT, find(url, None))
        .await
        .unwrap_or(Err(RadioError::Timeout));
    match &result {
        Ok(track) => debug!("found the radio {} at {host}", track.title),
        Err(err) if err.is_failure() => warn!("the radio at {host} failed: {}", chain(err)),
        Err(err) => debug!("the link at {host} is no radio: {}", chain(err)),
    }
    result
}

/// A station as Radio Browser lists it. Anyone may add a station there, so its links are
/// checked like links on the chat, and its name and page like those a station gives.
#[derive(Default, Deserialize)]
pub(super) struct Listing {
    #[serde(default, deserialize_with = "or_default")]
    pub(super) name: String,
    /// The link the station was added with, followed by the bot like a link on the chat.
    #[serde(default, deserialize_with = "or_default")]
    pub(super) url: String,
    /// `url` with its playlist and redirects followed when Radio Browser last checked it.
    /// Tried after `url`: a redirect of a station often leads to a link with a token that
    /// runs out.
    #[serde(default, deserialize_with = "or_default")]
    pub(super) url_resolved: String,
    #[serde(default, deserialize_with = "or_default")]
    pub(super) homepage: String,
    /// 1 for HLS, which the bot cannot play yet.
    #[serde(default, deserialize_with = "or_default")]
    pub(super) hls: u8,
}

/// `null` as the default, one listing with a `null` must not fail the whole search.
fn or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

impl Listing {
    /// The links to try, the one the station was added with first. None for HLS.
    fn streams(&self) -> impl Iterator<Item = Url> {
        let web = |link: &str| Url::parse(link).ok().filter(is_web);
        [&self.url, &self.url_resolved]
            .into_iter()
            .filter(|_| self.hls == 0)
            .filter_map(move |link| web(link))
    }
}

/// The station Radio Browser finds first by the name `phrase` among those that work, the
/// most played first. When a link does not answer as a radio, the next one plays, at
/// most `MAX_TRIES` different links, each within `TRY_TIMEOUT`. `NotPlaying` when none
/// does. Its name and homepage are those Radio Browser lists, a station often gives a
/// placeholder or nothing.
pub(super) async fn search(api: &str, phrase: &str) -> Result<TrackRef, RadioError> {
    let client = client()?;
    let listings = timeout(ANSWER_TIMEOUT, listings(client, api, phrase))
        .await
        .unwrap_or_else(|_| Err(Box::new(RadioError::Timeout)))
        .map_err(RadioError::Search)?;
    let mut tried: Vec<Url> = Vec::new();
    let mut failure = None;
    for listing in &listings {
        for stream in listing.streams() {
            if tried.len() == MAX_TRIES || tried.contains(&stream) {
                continue;
            }
            tried.push(stream.clone());
            let found = timeout(TRY_TIMEOUT, find(&stream, Some(listing)))
                .await
                .unwrap_or(Err(RadioError::Timeout));
            match found {
                Ok(track) => return Ok(track),
                Err(err) => {
                    debug!(
                        "a station of the radio search at {} failed: {}",
                        stream.host_str().unwrap_or_default(),
                        chain(&err)
                    );
                    failure = Some(err);
                }
            }
        }
    }
    match failure {
        Some(err) => Err(RadioError::NotPlaying(Box::new(err))),
        None if listings.iter().any(|listing| listing.hls != 0) => {
            debug!("the radio search found only HLS stations");
            Err(RadioError::Hls)
        }
        None => {
            debug!(
                "the radio search found {} stations without a link",
                listings.len()
            );
            Err(RadioError::NoStation)
        }
    }
}

/// The stations named like `phrase` that worked when Radio Browser last checked them.
async fn listings(
    client: &Client,
    api: &str,
    phrase: &str,
) -> Result<Vec<Listing>, Box<dyn Error + Send + Sync>> {
    let url = Url::parse_with_params(
        &format!("{api}/json/stations/search"),
        [
            ("name", phrase),
            ("limit", SEARCH_LIMIT),
            ("hidebroken", "true"),
            ("order", "clickcount"),
            ("reverse", "true"),
        ],
    )?;
    let mut response = get(client, &url, false).await?;
    let body = read_body(&mut response, MAX_SEARCH)
        .await?
        .ok_or("the answer is too big")?;
    Ok(serde_json::from_slice(&body)?)
}

/// The station at `url`, named after `listing` when it comes from a search.
async fn find(url: &Url, listing: Option<&Listing>) -> Result<TrackRef, RadioError> {
    let client = client()?;
    let mut response = get(client, url, true).await?;
    let format = match kind(response.url(), response.headers())? {
        Kind::Stream => return station(url.clone(), response.headers(), listing),
        Kind::Playlist(format) => format,
    };
    let text = read_playlist(&mut response).await?;
    let mut failure = RadioError::EmptyPlaylist;
    for entry in playlist_entries(&text, format, response.url())? {
        let found = match get(client, &entry, true).await {
            Ok(response) => match kind(response.url(), response.headers()) {
                Ok(Kind::Stream) => station(entry.clone(), response.headers(), listing),
                Ok(Kind::Playlist(_)) => Err(RadioError::NestedPlaylist),
                Err(err) => Err(err),
            },
            Err(err) => Err(err),
        };
        match found {
            Ok(track) => return Ok(track),
            Err(err) => {
                debug!(
                    "a stream of the playlist at {} failed: {}",
                    entry.host_str().unwrap_or_default(),
                    chain(&err)
                );
                failure = err;
            }
        }
    }
    Err(failure)
}

/// Reads a playlist up to `MAX_PLAYLIST` bytes.
async fn read_playlist(response: &mut Response) -> Result<String, RadioError> {
    let body = read_body(response, MAX_PLAYLIST)
        .await?
        .ok_or(RadioError::NotStream)?;
    Ok(decode(&body))
}

/// The whole answer, `None` when it is over `max` bytes.
async fn read_body(response: &mut Response, max: usize) -> Result<Option<Vec<u8>>, RadioError> {
    let mut body = Vec::new();
    while let Some(chunk) = next_chunk(response).await? {
        body.extend_from_slice(&chunk);
        if body.len() > max {
            return Ok(None);
        }
    }
    Ok(Some(body))
}

/// The next chunk of an answer, `None` at its end.
async fn next_chunk(response: &mut Response) -> Result<Option<Vec<u8>>, RadioError> {
    let chunk = timeout(READ_TIMEOUT, response.chunk())
        .await
        .map_err(|_| RadioError::Stalled)?
        .map_err(|err| RadioError::Dropped(err.without_url()))?;
    Ok(chunk.map(|chunk| chunk.to_vec()))
}

/// The bytes of audio between two metadata blocks, `None` when the station sends no
/// metadata. One the bot cannot use would leave the metadata in the audio.
pub(super) fn metaint(headers: &HeaderMap) -> Result<Option<usize>, RadioError> {
    let Some(value) = headers.get("icy-metaint") else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .filter(|metaint| (1..=MAX_METAINT).contains(metaint))
        .map(Some)
        .ok_or(RadioError::BadMetadata)
}

/// The station as a track. Its name as the title: the one `listing` gives, the one the
/// station gives (`icy-name`), or its host without either. Its page the same way.
pub(super) fn station(
    stream: Url,
    headers: &HeaderMap,
    listing: Option<&Listing>,
) -> Result<TrackRef, RadioError> {
    metaint(headers)?;
    let stream = StreamUrl(stream);
    let header = |name: &str| headers.get(name).map(|value| decode(value.as_bytes()));
    let title = listing
        .and_then(|listing| words(&listing.name))
        .or_else(|| header("icy-name").and_then(|name| words(&name)))
        .unwrap_or_else(|| stream.host().to_owned());
    let page = listing
        .and_then(|listing| homepage(&listing.homepage, &stream))
        .or_else(|| header("icy-url").and_then(|page| homepage(&page, &stream)));
    Ok(TrackRef {
        location: Location::Radio(Station { stream, page }),
        title,
        artist: None,
        duration: None,
    })
}

/// The homepage a station gives, `http` or `https`, without a scheme taken as `http`.
/// `None` when it is the stream itself (a link on the chat must never show the stream),
/// a placeholder without a domain (`N/A`), too long for the chat or holds brackets.
fn homepage(text: &str, stream: &StreamUrl) -> Option<Url> {
    let text = text.trim();
    let page = if text.contains("://") {
        Url::parse(text)
    } else {
        Url::parse(&format!("http://{text}"))
    }
    .ok()
    .filter(is_web)?;
    let host = page.host_str()?;
    let same = page.host_str() == stream.0.host_str() && page.path() == stream.0.path();
    let usable = host.contains('.')
        && page.as_str().len() <= MAX_PAGE
        && !page.as_str().contains(['[', ']']);
    (!same && usable).then_some(page)
}

/// Text from a station: UTF-8, or Latin-1 when it is not valid UTF-8.
fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&byte| char::from(byte)).collect(),
    }
}

/// Without control characters and outer spaces, at most `MAX_TEXT` characters. `None`
/// when nothing is left.
fn clean(text: &str) -> Option<String> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `clean` text with a letter or a digit. A name or a title of only punctuation (`-`) is
/// a placeholder of the station.
fn words(text: &str) -> Option<String> {
    clean(text).filter(|text| text.chars().any(char::is_alphanumeric))
}

/// Splits ICY metadata out of a stream: `metaint` bytes of audio, a length byte (times
/// 16), a metadata block, audio again.
pub(super) struct Icy {
    /// `None` when the station sends no metadata, all of it is audio.
    metaint: Option<usize>,
    part: Part,
}

enum Part {
    Audio { left: usize },
    Length,
    Meta { left: usize, block: Vec<u8> },
}

/// Up to `left` bytes off the front of `data`.
fn split_off<'a>(data: &mut &'a [u8], left: &mut usize) -> &'a [u8] {
    let (head, rest) = data.split_at((*left).min(data.len()));
    *data = rest;
    *left -= head.len();
    head
}

impl Icy {
    /// `metaint` checked by the function `metaint`.
    pub(super) fn new(metaint: Option<usize>) -> Self {
        Self {
            metaint,
            part: Part::Audio {
                left: metaint.unwrap_or(0),
            },
        }
    }

    /// The audio of `data` goes to `audio`, a title in its metadata to `now`.
    pub(super) fn feed(&mut self, mut data: &[u8], audio: &mut Vec<u8>, now: &NowPlaying) {
        let Some(metaint) = self.metaint else {
            audio.extend_from_slice(data);
            return;
        };
        while !data.is_empty() {
            match &mut self.part {
                Part::Audio { left } => {
                    audio.extend_from_slice(split_off(&mut data, left));
                    if *left == 0 {
                        self.part = Part::Length;
                    }
                }
                Part::Length => {
                    let Some((&length, rest)) = data.split_first() else {
                        break;
                    };
                    data = rest;
                    let left = usize::from(length) * 16;
                    // No block, the title stays as it is.
                    self.part = if left == 0 {
                        Part::Audio { left: metaint }
                    } else {
                        Part::Meta {
                            left,
                            block: Vec::with_capacity(left),
                        }
                    };
                }
                Part::Meta { left, block } => {
                    block.extend_from_slice(split_off(&mut data, left));
                    if *left == 0 {
                        if let Some(title) = stream_title(block) {
                            now.set(title);
                        }
                        self.part = Part::Audio { left: metaint };
                    }
                }
            }
        }
    }
}

/// The `StreamTitle` of a metadata block (`StreamTitle='Artist - Title'`, other keys may
/// follow). `None` when the block has none, `Some(None)` when it is empty or a placeholder.
fn stream_title(block: &[u8]) -> Option<Option<String>> {
    const KEY: &str = "StreamTitle='";
    let text = decode(block);
    let text = text.trim_end_matches('\0');
    let start = text.find(KEY)? + KEY.len();
    let rest = &text[start..];
    let end = rest
        .find("';")
        .unwrap_or(rest.trim_end().trim_end_matches('\'').len());
    Some(words(&rest[..end]))
}

/// Starts the stream of a station. It is fetched on a task of the runtime, and its audio
/// reaches ffmpeg through a channel. `now` gets what the station says it plays.
pub fn open(station: &Station, stop: &Stopper) -> Result<(AudioInput, NowPlaying), RadioError> {
    let runtime = Handle::try_current().map_err(|_| RadioError::Setup)?;
    let (sender, receiver) = mpsc::channel(CHUNKS);
    let now = NowPlaying::default();
    runtime.spawn(download(
        station.stream.clone(),
        sender,
        now.clone(),
        stop.token(),
    ));
    let reader = Chunks {
        receiver,
        chunk: Vec::new(),
        read: 0,
    };
    Ok((AudioInput::Stream(Box::new(reader)), now))
}

/// Sends the audio of `stream` until the playback stops or ffmpeg is gone. Any other end
/// is an error that goes to ffmpeg's input, the playback fails with it.
async fn download(
    stream: StreamUrl,
    sender: mpsc::Sender<io::Result<Vec<u8>>>,
    now: NowPlaying,
    stop: CancellationToken,
) {
    let result = tokio::select! {
        () = stop.cancelled() => return,
        () = sender.closed() => return,
        result = send_stream(&stream, &sender, &now) => result,
    };
    if let Err(err) = result {
        warn!("the radio at {} failed: {}", stream.host(), chain(&err));
        let _ = sender.send(Err(io::Error::other(err))).await;
    }
}

/// `Ok` when ffmpeg is gone. A stream not heard for `UNHEARD` is let go, it costs the
/// network and the station drops a listener that falls behind anyway. It is fetched again
/// once ffmpeg read what the channel held, while the rest of the audio the bot kept ready
/// plays, so it goes on live.
async fn send_stream(
    stream: &StreamUrl,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    now: &NowPlaying,
) -> Result<(), RadioError> {
    loop {
        match listen(stream, sender, now).await? {
            Listened::Closed => return Ok(()),
            Listened::Unheard { dropped } => {
                debug!(
                    "let the radio at {} go while it is not heard, {dropped} chunks dropped",
                    stream.host()
                );
                // ffmpeg read all the channel holds: room for the burst a station sends
                // on connecting. With less, most of it would be dropped, a gap after the
                // first chunk.
                if sender.reserve_many(CHUNKS).await.is_err() {
                    return Ok(());
                }
                debug!("the radio at {} is heard again", stream.host());
            }
        }
    }
}

/// Why `listen` let a stream go.
enum Listened {
    /// ffmpeg is gone.
    Closed,
    /// Nothing reached ffmpeg for `UNHEARD`, `dropped` chunks meanwhile.
    Unheard { dropped: usize },
}

/// One connection to a stream. A station never ends its stream on its own, so its end is
/// `Ended`.
async fn listen(
    stream: &StreamUrl,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    now: &NowPlaying,
) -> Result<Listened, RadioError> {
    let mut response = get(client()?, &stream.0, true).await?;
    if kind(response.url(), response.headers())? != Kind::Stream {
        return Err(RadioError::NotStream);
    }
    let mut icy = Icy::new(metaint(response.headers())?);
    let started = Instant::now();
    let mut received: u128 = 0;
    let mut dropped = 0;
    let mut heard = started;
    while let Some(chunk) = next_chunk(&mut response).await? {
        received += chunk.len() as u128;
        let allowed = MAX_BURST as u128 + started.elapsed().as_millis() * MAX_RATE as u128 / 1000;
        if received > allowed {
            return Err(RadioError::File);
        }
        let mut audio = Vec::with_capacity(chunk.len());
        icy.feed(&chunk, &mut audio, now);
        if audio.is_empty() {
            continue;
        }
        match sender.try_send(Ok(audio)) {
            Ok(()) => {
                if dropped > 0 {
                    debug!(
                        "dropped {dropped} chunks of the radio at {} while it was not heard",
                        stream.host()
                    );
                    dropped = 0;
                }
                heard = Instant::now();
            }
            // Paused: ffmpeg reads nothing while the frame buffer is full. What the station
            // sends meanwhile is missed, so the stream goes on live after a resume.
            Err(TrySendError::Full(_)) => {
                dropped += 1;
                if heard.elapsed() >= UNHEARD {
                    return Ok(Listened::Unheard { dropped });
                }
            }
            Err(TrySendError::Closed(_)) => return Ok(Listened::Closed),
        }
    }
    Err(RadioError::Ended)
}

/// `err` and its sources, outermost first.
fn sources<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(err), |&err| err.source())
}

/// The message with its sources, for the log. None of them holds a link.
fn chain(err: &(dyn std::error::Error + 'static)) -> String {
    sources(err)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

/// ffmpeg's input: the chunks of `download`, an error as a read error, the end when the
/// download is over.
struct Chunks {
    receiver: mpsc::Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    /// How much of `chunk` was read.
    read: usize,
}

impl io::Read for Chunks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.read == self.chunk.len() {
            // On the thread that feeds ffmpeg, never on the runtime.
            match self.receiver.blocking_recv() {
                Some(chunk) => {
                    self.chunk = chunk?;
                    self.read = 0;
                }
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.read);
        buf[..n].copy_from_slice(&self.chunk[self.read..self.read + n]);
        self.read += n;
        Ok(n)
    }
}
