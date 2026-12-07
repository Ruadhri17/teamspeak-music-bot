use std::{
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

use reqwest::header::HeaderMap;
use url::Url;

use super::{Reply, STREAM, found, open_track, radio_failure, read_all, reply, serve, shown};
use crate::{
    process::Stopper,
    sources::radio::{
        RadioError,
        net::{Blocked, is_public, own_addresses, public_only, reachable},
        station::station,
    },
};

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn public_addresses_are_allowed() {
    for text in [
        "1.1.1.1",
        "8.8.8.8",
        "100.63.255.255",
        "100.128.0.1",
        "172.32.0.1",
        "2606:4700::1111",
        "2a00:1450::1",
        "::ffff:1.1.1.1",
        "64:ff9b::101:101",
        "2002:101:101::",
        "2001:4860::8888",
    ] {
        assert!(is_public(ip(text)), "{text}");
    }
}

#[test]
fn private_and_special_addresses_are_refused() {
    for text in [
        "127.0.0.1",
        "127.1.2.3",
        "10.1.2.3",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "100.127.255.255",
        "0.0.0.0",
        "0.1.2.3",
        "192.0.0.1",
        "192.0.2.1",
        "198.18.0.1",
        "198.19.255.255",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "fc00::1",
        "fd12:3456::1",
        "ff02::1",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "64:ff9b::a00:1",
        "2002:7f00:1::",
        "2002:c0a8:101::",
        "2001::1",
        "2001:db8::1",
        "3fff::1",
        "::127.0.0.1",
    ] {
        assert!(!is_public(ip(text)), "{text}");
    }
}

#[tokio::test]
async fn a_redirect_is_followed() {
    let server = serve(&[
        (
            "/old",
            reply(
                "HTTP/1.1 302 Found\nLocation: /live\nContent-Length: 0",
                b"",
            ),
        ),
        ("/live", reply(STREAM, b"").stalling()),
    ])
    .await;
    assert_eq!(found(&server.url("/old")).await.unwrap().title, "Test FM");
}

#[tokio::test]
async fn endless_redirects_are_refused() {
    let server = serve(&[(
        "/loop",
        reply(
            "HTTP/1.1 301 Moved\nLocation: /loop\nContent-Length: 0",
            b"",
        ),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/loop")).await,
        Err(RadioError::Redirects)
    ));
    assert_eq!(server.requests().len(), 6);
}

#[tokio::test]
async fn a_redirect_to_a_private_address_is_refused() {
    for target in [
        "http://10.0.0.1/live",
        "http://127.0.0.1:1/live",
        "http://[::1]/live",
        "http://localhost/live",
    ] {
        let head = format!("HTTP/1.1 302 Found\nLocation: {target}\nContent-Length: 0");
        let server = serve(&[("/go", reply(&head, b""))]).await;
        assert!(
            matches!(found(&server.url("/go")).await, Err(RadioError::Private)),
            "{target}"
        );
    }
}

#[tokio::test]
async fn a_redirect_out_of_the_web_is_refused() {
    let server = serve(&[(
        "/go",
        reply(
            "HTTP/1.1 302 Found\nLocation: file:///etc/passwd\nContent-Length: 0",
            b"",
        ),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/go")).await,
        Err(RadioError::BadRedirect)
    ));
}

#[tokio::test]
async fn a_local_server_is_never_reached() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let link = format!("http://127.0.0.1:{port}/live");
    assert!(matches!(found(&link).await, Err(RadioError::Private)));
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}

#[tokio::test]
async fn a_silent_server_times_out() {
    let server = serve(&[("/live", Reply::silent())]).await;
    let started = Instant::now();
    assert!(matches!(
        found(&server.url("/live")).await,
        Err(RadioError::Timeout)
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn the_bots_own_addresses_are_never_reachable() {
    let public = ip("1.1.1.1");
    assert!(reachable(public, &[]));
    assert!(!reachable(public, &[public]));
    assert!(!reachable(ip("::ffff:1.1.1.1"), &[public]));
    let own = own_addresses();
    for address in &own {
        assert!(!reachable(*address, &own), "{address}");
    }
}

#[test]
fn a_name_keeps_only_its_public_addresses() {
    let addr = |text: &str| -> SocketAddr { text.parse().unwrap() };
    assert_eq!(
        public_only(
            [addr("8.8.8.8:0"), addr("127.0.0.1:0"), addr("[fd00::1]:0")],
            &[]
        ),
        Ok(vec![addr("8.8.8.8:0")])
    );
    assert_eq!(public_only([addr("127.0.0.1:0")], &[]), Err(Blocked));
    assert_eq!(
        public_only([addr("8.8.8.8:0")], &[ip("8.8.8.8")]),
        Err(Blocked)
    );
}

#[tokio::test]
async fn a_failed_request_never_shows_its_link() {
    let server = serve(&[(
        "/;?token=secret",
        reply(
            "ICY 200 OK\nicy-name: Old FM\nContent-Type: audio/mpeg",
            b"abcd",
        )
        .stalling(),
    )])
    .await;
    let err = found(&server.url("/;?token=secret")).await.unwrap_err();
    assert!(matches!(err, RadioError::Connect(_)), "{err:?}");
    let text = shown(&err);
    assert!(!text.contains("secret"), "{text}");
}

#[tokio::test]
async fn a_name_that_leads_to_a_private_address_is_never_played() {
    let server = serve(&[("/live", reply(STREAM, b"abcd").stalling())]).await;
    let link = server.url("/live").replace("127.0.0.1", "localhost");
    let track = station(Url::parse(&link).unwrap(), &HeaderMap::new(), None).unwrap();
    let (reader, _) = open_track(&track, &Stopper::new());
    let (data, end) = read_all(reader).await;
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::Private));
    assert!(server.requests().is_empty());
}

#[tokio::test]
#[ignore = "run alone by a_proxy_of_the_environment_is_never_used"]
async fn a_radio_under_a_proxy_fails_on_its_own() {
    assert!(matches!(
        found("http://radio.invalid/live").await,
        Err(RadioError::Connect(_) | RadioError::Private)
    ));
}

#[test]
fn a_proxy_of_the_environment_is_never_used() {
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "sources::radio::tests::net::a_radio_under_a_proxy_fails_on_its_own",
            "--exact",
            "--ignored",
        ])
        .env("HTTP_PROXY", &address)
        .env("http_proxy", &address)
        .env("ALL_PROXY", &address)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
    assert!(proxy.accept().is_err());
}

#[test]
fn edges_of_special_ranges_are_public() {
    for text in [
        "223.255.255.255",
        "192.0.1.1",
        "198.17.255.255",
        "198.20.0.1",
        "3fff:1000::1",
        "2001:200::1",
    ] {
        assert!(is_public(ip(text)), "{text}");
    }
    assert!(!is_public(ip("2001:1ff::1")));
}

#[tokio::test]
async fn a_redirect_without_a_target_is_refused() {
    let server = serve(&[
        ("/go", reply("HTTP/1.1 302 Found\nContent-Length: 0", b"")),
        ("/same", reply("HTTP/1.1 304 Not Modified", b"")),
    ])
    .await;
    assert!(matches!(
        found(&server.url("/go")).await,
        Err(RadioError::BadRedirect)
    ));
    assert!(matches!(
        found(&server.url("/same")).await,
        Err(RadioError::Status(304))
    ));
}
