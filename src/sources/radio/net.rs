//! The network of the radio: only public addresses that are not the bot's own are
//! reached, also after a redirect and through a name, see `reachable` and `PublicOnly`.
//! The one HTTP client of the radio, its time limits and the readers of its answers.

#[cfg(test)]
use std::sync::Mutex;
use std::{
    mem,
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::LazyLock,
    time::Duration,
};

use reqwest::{
    Client, Response, StatusCode, Version,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{HeaderMap, HeaderName, HeaderValue, LOCATION},
    redirect,
};
use serde::de::DeserializeOwned;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{debug, error};
use url::{Host, Url};

use super::{BoxError, Limit, RadioError, chain, sources};

/// How long a connection may take, TLS included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the answer to a request may take, connecting included, and the head of an
/// old Shoutcast answer with it.
const ANSWER_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(1),
    real: Duration::from_secs(15),
};

/// How long a stream may send nothing before it counts as dropped. A stream sends all
/// the time, a few seconds of silence are still bytes.
const READ_TIMEOUT: Limit = Limit {
    test: Duration::from_secs(1),
    real: Duration::from_secs(20),
};
const MAX_REDIRECTS: usize = 5;
/// The status line and headers of an old Shoutcast answer are a few hundred bytes.
const MAX_ICY_HEAD: usize = 16 * 1024;

const USER_AGENT: &str = concat!("tsmusic/", env!("CARGO_PKG_VERSION"));

/// Loopback ports of test servers, the only local addresses tests may reach.
#[cfg(test)]
pub(crate) static TEST_PORTS: Mutex<Vec<u16>> = Mutex::new(Vec::new());

/// Whether the bot may connect to `ip` on `port`, see `reachable`. The own addresses
/// are looked up only for a public `ip`, the lookup blocks for a moment on some hosts.
fn allowed(ip: IpAddr, port: u16) -> bool {
    test_server(ip, port) || (is_public(ip) && reachable(ip, &own_addresses()))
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
pub(super) fn is_web(url: &Url) -> bool {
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
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            // Like `allowed`, only a public address needs them.
            let own = if found.iter().any(|addr| is_public(addr.ip())) {
                own_addresses()
            } else {
                Vec::new()
            };
            let addrs: Addrs = Box::new(public_only(found, &own)?.into_iter());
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
/// connection: a server may close a kept one while the next request goes out. It takes
/// an answer without an HTTP status line, see `Answer`. One that is no `ICY` answer
/// cannot be read, also from a directory of stations.
static CLIENT: LazyLock<Option<Client>> = LazyLock::new(|| {
    Client::builder()
        .dns_resolver(PublicOnly)
        .no_proxy()
        .pool_max_idle_per_host(0)
        .redirect(redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http1_only()
        .http09_responses()
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .inspect_err(|err| error!("the radio cannot start: {}", chain(err)))
        .ok()
});

pub(super) fn client() -> Result<&'static Client, RadioError> {
    CLIENT.as_ref().ok_or(RadioError::Setup)
}

/// A successful answer: its headers and its body. An old Shoutcast server answers
/// `ICY 200 OK` in place of `HTTP/1.1 200 OK`. The HTTP client takes that for an
/// HTTP/0.9 answer, which has no headers, so its status line and headers are read here
/// from the start of the body. Any other answer without an HTTP status line, like
/// another protocol on the port, cannot be read.
pub(super) struct Answer {
    /// Holds the headers of an old Shoutcast answer too.
    response: Response,
    /// The body read together with the headers of an old Shoutcast answer.
    first: Vec<u8>,
}

impl Answer {
    /// The link after the redirects.
    pub(super) fn url(&self) -> &Url {
        self.response.url()
    }

    pub(super) fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    /// The next chunk of the body, `None` at its end.
    pub(super) async fn chunk(&mut self) -> Result<Option<Vec<u8>>, RadioError> {
        if !self.first.is_empty() {
            return Ok(Some(mem::take(&mut self.first)));
        }
        next_chunk(&mut self.response).await
    }

    /// The whole body, `None` when it is over `max` bytes.
    pub(super) async fn body(&mut self, max: usize) -> Result<Option<Vec<u8>>, RadioError> {
        let mut body = Vec::new();
        while let Some(chunk) = self.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() > max {
                return Ok(None);
            }
        }
        Ok(Some(body))
    }
}

/// The answer of an old Shoutcast server, its status line and headers read from the
/// start of the body by `deadline`. An answer that does not start with `ICY ` fails at
/// once. One that ends within its head fails with its status, or as ended.
async fn icy_answer(mut response: Response, deadline: Instant) -> Result<Answer, RadioError> {
    let read = async {
        let mut data = Vec::new();
        loop {
            if !b"ICY ".starts_with(&data[..data.len().min(4)]) {
                return Err(RadioError::BadAnswer);
            }
            if let Some((head, body)) = head_end(&data[..data.len().min(MAX_ICY_HEAD)]) {
                *response.headers_mut() = icy_head(&data[..head])?;
                data.drain(..body);
                return Ok(data);
            }
            if data.len() >= MAX_ICY_HEAD {
                return Err(RadioError::BadAnswer);
            }
            match next_chunk(&mut response).await? {
                Some(chunk) => data.extend_from_slice(&chunk),
                None if data.contains(&b'\n') => {
                    return Err(icy_head(&data).err().unwrap_or(RadioError::Ended));
                }
                None => return Err(RadioError::BadAnswer),
            }
        }
    };
    let first = timeout_at(deadline, read)
        .await
        .map_err(|_| RadioError::Timeout)??;
    Ok(Answer { response, first })
}

/// Where the head of an answer ends and where its body starts, after the first empty
/// line. A line may end in `\r\n` or in `\n` alone.
pub(super) fn head_end(data: &[u8]) -> Option<(usize, usize)> {
    (0..data.len()).find_map(|at| {
        let rest = &data[at..];
        if rest.starts_with(b"\n\n") {
            Some((at, at + 2))
        } else if rest.starts_with(b"\n\r\n") {
            Some((at, at + 3))
        } else {
            None
        }
    })
}

/// The headers of an `ICY 200 OK` head. Another status is an error, a redirect is not
/// followed. A line that is no header is left out, but a broken `icy-metaint` fails: its
/// metadata would play as audio.
pub(super) fn icy_head(head: &[u8]) -> Result<HeaderMap, RadioError> {
    let mut lines = head.split(|&byte| byte == b'\n');
    let status = lines
        .next()
        .and_then(|line| line.strip_prefix(b"ICY "))
        .and_then(|rest| std::str::from_utf8(rest).ok())
        .and_then(|rest| rest.split_whitespace().next()?.parse::<u16>().ok())
        .ok_or(RadioError::BadAnswer)?;
    if !(200..300).contains(&status) {
        return Err(RadioError::Status(status));
    }
    let mut headers = HeaderMap::new();
    for line in lines {
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            continue;
        };
        let name = line[..colon].trim_ascii();
        let value = line[colon + 1..].trim_ascii();
        match (HeaderName::from_bytes(name), HeaderValue::from_bytes(value)) {
            (Ok(name), Ok(value)) => {
                headers.append(name, value);
            }
            _ if name.eq_ignore_ascii_case(b"icy-metaint") => return Err(RadioError::BadMetadata),
            _ => {}
        }
    }
    Ok(headers)
}

/// `GET`, with the metadata of a stream asked for when `metadata`, following up to
/// `MAX_REDIRECTS` redirects. Each address is checked before it is reached. Gives a
/// successful answer.
pub(super) async fn get(client: &Client, url: &Url, metadata: bool) -> Result<Answer, RadioError> {
    let mut url = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        check(&url)?;
        let mut request = client.get(url.clone());
        if metadata {
            request = request.header("Icy-MetaData", "1");
        }
        let deadline = Instant::now() + ANSWER_TIMEOUT.get();
        let response = timeout_at(deadline, request.send())
            .await
            .map_err(|_| RadioError::Timeout)?
            .map_err(request_error)?;
        if response.version() == Version::HTTP_09 {
            return icy_answer(response, deadline).await;
        }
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
        return Ok(Answer {
            response,
            first: Vec::new(),
        });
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

/// A JSON answer of at most `max` bytes at `url`, checked like a link on the chat.
pub(super) async fn read_json<T: DeserializeOwned>(
    client: &Client,
    url: &Url,
    max: usize,
) -> Result<T, BoxError> {
    let body = get(client, url, false)
        .await?
        .body(max)
        .await?
        .ok_or("the answer is too big")?;
    Ok(serde_json::from_slice(&body)?)
}

/// The next chunk of an answer, `None` at its end.
async fn next_chunk(response: &mut Response) -> Result<Option<Vec<u8>>, RadioError> {
    let chunk = timeout(READ_TIMEOUT.get(), response.chunk())
        .await
        .map_err(|_| RadioError::Stalled)?
        .map_err(|err| RadioError::Dropped(err.without_url()))?;
    Ok(chunk.map(|chunk| chunk.to_vec()))
}
