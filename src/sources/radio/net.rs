//! The network of the radio: only public addresses that are not the bot's own are
//! reached, also after a redirect and through a name, see `reachable` and `PublicOnly`.
//! The one HTTP client of the radio, its time limits and the readers of its answers.

#[cfg(test)]
use std::sync::Mutex;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::LazyLock,
    time::Duration,
};

use reqwest::{
    Client, Response, StatusCode,
    dns::{Addrs, Name, Resolve, Resolving},
    header::LOCATION,
    redirect,
};
use serde::de::DeserializeOwned;
use tokio::time::timeout;
use tracing::{debug, error};
use url::{Host, Url};

use super::{BoxError, RadioError, chain, sources};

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

const USER_AGENT: &str = concat!("tsmusic/", env!("CARGO_PKG_VERSION"));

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

pub(super) fn client() -> Result<&'static Client, RadioError> {
    CLIENT.as_ref().ok_or(RadioError::Setup)
}

/// `GET`, with the metadata of a stream asked for when `metadata`, following up to
/// `MAX_REDIRECTS` redirects. Each address is checked before it is reached. Gives a
/// successful answer.
pub(super) async fn get(
    client: &Client,
    url: &Url,
    metadata: bool,
) -> Result<Response, RadioError> {
    let mut url = url.clone();
    for _ in 0..=MAX_REDIRECTS {
        check(&url)?;
        let mut request = client.get(url.clone());
        if metadata {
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

/// A JSON answer of at most `max` bytes at `url`, checked like a link on the chat.
pub(super) async fn read_json<T: DeserializeOwned>(
    client: &Client,
    url: &Url,
    max: usize,
) -> Result<T, BoxError> {
    let mut response = get(client, url, false).await?;
    let body = read_body(&mut response, max)
        .await?
        .ok_or("the answer is too big")?;
    Ok(serde_json::from_slice(&body)?)
}

/// The whole answer, `None` when it is over `max` bytes.
pub(super) async fn read_body(
    response: &mut Response,
    max: usize,
) -> Result<Option<Vec<u8>>, RadioError> {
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
pub(super) async fn next_chunk(response: &mut Response) -> Result<Option<Vec<u8>>, RadioError> {
    let chunk = timeout(READ_TIMEOUT, response.chunk())
        .await
        .map_err(|_| RadioError::Stalled)?
        .map_err(|err| RadioError::Dropped(err.without_url()))?;
    Ok(chunk.map(|chunk| chunk.to_vec()))
}
