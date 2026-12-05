//! `radio` source: internet radio streams (Icecast, Shoutcast) by their links. The bot
//! fetches them itself over HTTP, no helper program runs.
//!
//! - Any `http` or `https` link of a host no other source knows comes here.
//! - A link may point to the stream or to a `.pls` or `.m3u` playlist of it, the first
//!   stream of the playlist plays.
//! - TODO: HLS (`.m3u8`), it is refused for now.
//! - Links come from anyone on the chat, so only public addresses are reached, see
//!   `is_public`. A link to the network of the bot itself (a router page, a local
//!   service) is refused, also after a redirect.
//! - A link may hold a token (`?token=`). Only the host of a link reaches the log, its
//!   path and query never do, and the chat links to the page of the station instead.
//! - The song the station plays now comes from the ICY metadata of the stream
//!   (`StreamTitle`), when the station sends it, see `NowPlaying`.
//! - A stream plays until the station ends it or the connection drops, then the queue
//!   moves on.

use std::{
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use reqwest::{
    Client, Response, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, LOCATION},
    redirect,
};
use tokio::{
    runtime::Handle,
    sync::mpsc::{self, error::TrySendError},
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use url::{Host, Url};

use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{Found, Location, QueryType, TrackRef},
};

/// How long a connection may take, TLS included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the answer to a request may take once connected.
const ANSWER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(15)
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
/// Chunks of a stream between the download and ffmpeg, a few seconds of audio. Room
/// for the burst a station sends when a listener connects.
const CHUNKS: usize = 64;
/// Bytes of audio between two metadata blocks. Stations send about 16 KB, a much bigger
/// number is not ICY.
const MAX_METAINT: usize = 1024 * 1024;
/// The longest station name or song title kept, in characters.
const MAX_TEXT: usize = 200;
const USER_AGENT: &str = concat!("tsmusic/", env!("CARGO_PKG_VERSION"));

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
    /// The homepage the station gives (`icy-url`), never the stream. Safe in a chat link.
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
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Messages go to the chat, so they never contain a link or server output.
/// Details stay in `source()` for the log.
#[derive(Debug, thiserror::Error)]
pub enum RadioError {
    #[error("radio takes a link to a stream, it has no search")]
    NoSearch,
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
    #[error("the radio link redirects to something that is not a web link")]
    BadRedirect,
    #[error("this link is not a radio stream")]
    NotStream,
    #[error("this link is an audio file, not a radio stream")]
    File,
    #[error("HLS radio streams are not supported yet")]
    Hls,
    #[error("the radio playlist has no stream")]
    EmptyPlaylist,
    #[error("the radio playlist points to another playlist")]
    NestedPlaylist,
    #[error("the radio stopped sending")]
    Stalled,
    #[error("the radio connection dropped")]
    Dropped(#[source] reqwest::Error),
    #[error("the radio cannot start here")]
    NoRuntime,
}

/// Loopback ports of test servers, the only local addresses tests may reach.
#[cfg(test)]
pub(crate) static TEST_PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// Whether the bot may connect to `ip`, see `is_public`.
#[cfg(not(test))]
fn allowed(ip: IpAddr, _port: u16) -> bool {
    is_public(ip)
}

#[cfg(test)]
fn allowed(ip: IpAddr, port: u16) -> bool {
    is_public(ip) || (ip.is_loopback() && TEST_PORTS.lock().unwrap().contains(&port))
}

/// The scheme and an address in the link itself. A name is checked by `PublicOnly`
/// when it is resolved.
fn check(url: &Url) -> Result<(), RadioError> {
    if !matches!(url.scheme(), "http" | "https") {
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

/// Resolves names only to public addresses. A name with only other addresses fails with
/// `Blocked`, so a name cannot lead where an address in the link may not.
struct PublicOnly;

/// The name has no address the bot may reach.
#[derive(Debug, thiserror::Error)]
#[error("the name has no public address")]
struct Blocked;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let allowed: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|addr| is_public(addr.ip()))
                .collect();
            if allowed.is_empty() {
                return Err(Blocked.into());
            }
            let addrs: Addrs = Box::new(allowed.into_iter());
            Ok(addrs)
        })
    }
}

/// A client that resolves through `PublicOnly`, follows no redirect itself (`get` checks
/// each one) and uses no proxy (a proxy would resolve names itself). Every request gets
/// a new connection: a server may close a kept one while the next request goes out.
fn client() -> Result<Client, RadioError> {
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
        .map_err(|err| RadioError::Connect(err.without_url()))
}

/// `GET` with ICY metadata asked for, following up to `MAX_REDIRECTS` redirects. Each
/// address is checked before it is reached. Gives a successful answer.
async fn get(client: &Client, url: &Url) -> Result<Response, RadioError> {
    let mut url = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        check(&url)?;
        let request = client.get(url.clone()).header("Icy-MetaData", "1").send();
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
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&err);
    while let Some(err) = source {
        if err.is::<Blocked>() {
            return RadioError::Private;
        }
        source = err.source();
    }
    if err.is_timeout() {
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
    let icy = headers.keys().any(|name| name.as_str().starts_with("icy-"));
    match content_type.as_str() {
        "audio/x-scpls" => return Ok(Kind::Pls),
        "audio/x-mpegurl"
        | "audio/mpegurl"
        | "application/x-mpegurl"
        | "application/vnd.apple.mpegurl" => return Ok(Kind::M3u),
        _ => {}
    }
    let path = url.path().to_ascii_lowercase();
    let generic = matches!(
        content_type.as_str(),
        "" | "text/plain" | "application/octet-stream"
    );
    if generic && path.ends_with(".pls") {
        return Ok(Kind::Pls);
    }
    if generic && (path.ends_with(".m3u") || path.ends_with(".m3u8")) {
        return Ok(Kind::M3u);
    }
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

/// The first stream of a playlist, relative to `base` when it is relative.
pub(super) fn playlist_entry(text: &str, kind: Kind, base: &Url) -> Result<Url, RadioError> {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let entry = match kind {
        Kind::Pls => lines
            .filter_map(|line| line.split_once('='))
            .find(|(key, _)| {
                key.trim()
                    .get(..4)
                    .is_some_and(|start| start.eq_ignore_ascii_case("file"))
            })
            .map(|(_, value)| value.trim()),
        Kind::M3u => {
            if text
                .lines()
                .any(|line| line.trim_start().starts_with("#EXT-X-"))
            {
                return Err(RadioError::Hls);
            }
            lines.find(|line| !line.starts_with('#'))
        }
        Kind::Stream => None,
    };
    entry
        .and_then(|entry| base.join(entry).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or(RadioError::EmptyPlaylist)
}

/// The station of a link, by the headers of its stream: the stream itself is not read.
pub async fn resolve(query: &QueryType) -> Result<Found, RadioError> {
    let QueryType::Link(url) = query else {
        return Err(RadioError::NoSearch);
    };
    let client = client()?;
    let mut stream = url.clone();
    let mut response = get(&client, &stream).await?;
    let mut kind = kind(response.url(), response.headers())?;
    if kind != Kind::Stream {
        let text = read_playlist(&mut response).await?;
        stream = playlist_entry(&text, kind, response.url())?;
        response = get(&client, &stream).await?;
        kind = self::kind(response.url(), response.headers())?;
        if kind != Kind::Stream {
            return Err(RadioError::NestedPlaylist);
        }
    }
    let track = station(stream, response.headers());
    debug!(
        "found the radio {} at {}",
        track.title,
        url.host_str().unwrap_or_default()
    );
    Ok(Found::track(track))
}

/// Reads a playlist up to `MAX_PLAYLIST` bytes.
async fn read_playlist(response: &mut Response) -> Result<String, RadioError> {
    let mut body = Vec::new();
    while let Some(chunk) = next_chunk(response).await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_PLAYLIST {
            return Err(RadioError::NotStream);
        }
    }
    Ok(text(&body))
}

/// The next chunk of an answer, `None` at its end.
async fn next_chunk(response: &mut Response) -> Result<Option<Vec<u8>>, RadioError> {
    let chunk = timeout(READ_TIMEOUT, response.chunk())
        .await
        .map_err(|_| RadioError::Stalled)?
        .map_err(|err| RadioError::Dropped(err.without_url()))?;
    Ok(chunk.map(|chunk| chunk.to_vec()))
}

/// The station as a track: its name (`icy-name`) as the title, its host without one.
pub(super) fn station(stream: Url, headers: &HeaderMap) -> TrackRef {
    let stream = StreamUrl(stream);
    let header = |name: &str| headers.get(name).map(|value| text(value.as_bytes()));
    let title = header("icy-name")
        .and_then(|name| clean(&name))
        .unwrap_or_else(|| stream.host().to_owned());
    let page = header("icy-url").and_then(|page| homepage(&page, &stream));
    TrackRef {
        location: Location::Radio(Station { stream, page }),
        title,
        artist: None,
        duration: None,
    }
}

/// The homepage a station gives, `http` or `https`, without a scheme taken as `http`.
/// `None` when it is the stream itself, a link on the chat must never show the stream.
fn homepage(text: &str, stream: &StreamUrl) -> Option<Url> {
    let text = text.trim();
    let page = Url::parse(text)
        .or_else(|_| Url::parse(&format!("http://{text}")))
        .ok()
        .filter(|page| matches!(page.scheme(), "http" | "https"))?;
    let same = page.host_str() == stream.0.host_str() && page.path() == stream.0.path();
    (!same && page.host_str().is_some()).then_some(page)
}

/// Text from a station: UTF-8, or Latin-1 when it is not valid UTF-8.
fn text(bytes: &[u8]) -> String {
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

impl Icy {
    pub(super) fn new(metaint: Option<usize>) -> Self {
        let metaint = metaint.filter(|metaint| (1..=MAX_METAINT).contains(metaint));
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
                    let take = (*left).min(data.len());
                    audio.extend_from_slice(&data[..take]);
                    data = &data[take..];
                    *left -= take;
                    if *left == 0 {
                        self.part = Part::Length;
                    }
                }
                Part::Length => {
                    let left = usize::from(data[0]) * 16;
                    data = &data[1..];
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
                    let take = (*left).min(data.len());
                    block.extend_from_slice(&data[..take]);
                    data = &data[take..];
                    *left -= take;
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
/// follow). `None` when the block has none, `Some(None)` when it is empty.
fn stream_title(block: &[u8]) -> Option<Option<String>> {
    const KEY: &str = "StreamTitle='";
    let text = text(block);
    let text = text.trim_end_matches('\0');
    let start = text.find(KEY)? + KEY.len();
    let rest = &text[start..];
    let end = rest
        .find("';")
        .unwrap_or(rest.trim_end().trim_end_matches('\'').len());
    Some(clean(&rest[..end]))
}

/// Starts the stream of a station. It is fetched on a task of the runtime, and its audio
/// reaches ffmpeg through a channel. `now` gets what the station says it plays.
pub fn open(station: &Station, stop: &Stopper) -> Result<(AudioInput, NowPlaying), RadioError> {
    let runtime = Handle::try_current().map_err(|_| RadioError::NoRuntime)?;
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

/// Sends the audio of `stream` until it ends, the playback stops or ffmpeg is gone.
/// An error goes to ffmpeg's input, the playback fails with it.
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
    match result {
        Ok(()) => debug!("the radio at {} ended its stream", stream.host()),
        Err(err) => {
            warn!("the radio at {} failed: {}", stream.host(), chain(&err));
            let _ = sender.send(Err(io::Error::other(err))).await;
        }
    }
}

async fn send_stream(
    stream: &StreamUrl,
    sender: &mpsc::Sender<io::Result<Vec<u8>>>,
    now: &NowPlaying,
) -> Result<(), RadioError> {
    let client = client()?;
    let mut response = get(&client, &stream.0).await?;
    if kind(response.url(), response.headers())? != Kind::Stream {
        return Err(RadioError::NotStream);
    }
    let metaint = response
        .headers()
        .get("icy-metaint")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok());
    let mut icy = Icy::new(metaint);
    while let Some(chunk) = next_chunk(&mut response).await? {
        let mut audio = Vec::with_capacity(chunk.len());
        icy.feed(&chunk, &mut audio, now);
        if audio.is_empty() {
            continue;
        }
        match sender.try_send(Ok(audio)) {
            // Paused: ffmpeg reads nothing while the frame buffer is full. The download
            // goes on, a station drops a listener that falls behind, so what it sends
            // meanwhile is missed and the stream goes on live after a resume.
            Ok(()) | Err(TrySendError::Full(_)) => {}
            Err(TrySendError::Closed(_)) => break,
        }
    }
    Ok(())
}

/// The message with its sources, for the log. None of them holds a link.
fn chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(err) = source {
        text += &format!(": {err}");
        source = err.source();
    }
    text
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
