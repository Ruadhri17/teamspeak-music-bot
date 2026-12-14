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
        net::{Blocked, head_end, icy_head, is_public, own_addresses, public_only, reachable},
        picture,
        station::{Delivery, station},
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
        reply("HTTP/1.1 ABC OK\nContent-Type: audio/mpeg", b"abcd").stalling(),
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
    let track = station(
        Url::parse(&link).unwrap(),
        Delivery::Stream,
        &HeaderMap::new(),
        None,
    )
    .unwrap();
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

#[test]
fn an_old_shoutcast_head_gives_its_headers() {
    let head = b"ICY 200 OK\r\nicy-name:Old FM \r\nICY-METAINT: 8192\r\nno header\r\ncontent-type: audio/mpeg";
    let headers = icy_head(head).unwrap();
    assert_eq!(headers["icy-name"], "Old FM");
    assert_eq!(headers["icy-metaint"], "8192");
    assert_eq!(headers["content-type"], "audio/mpeg");
    assert_eq!(headers.len(), 3);
    let latin = icy_head(b"ICY 200 OK\nicy-name: Caf\xe9 FM").unwrap();
    assert_eq!(latin["icy-name"].as_bytes(), b"Caf\xe9 FM");
}

#[test]
fn an_old_shoutcast_head_with_another_status_fails() {
    assert!(matches!(
        icy_head(b"ICY 302 Found"),
        Err(RadioError::Status(302))
    ));
    assert!(matches!(
        icy_head(b"HTTP/1.1 200 OK"),
        Err(RadioError::BadAnswer)
    ));
    assert!(matches!(
        icy_head(b"XYZ 200 OK"),
        Err(RadioError::BadAnswer)
    ));
}

#[test]
fn a_head_ends_at_the_first_empty_line() {
    assert_eq!(head_end(b"ICY 200 OK\r\na: b\r\n\r\nabcd"), Some((17, 20)));
    assert_eq!(head_end(b"ICY 200 OK\na: b\n\nabcd"), Some((15, 17)));
    assert_eq!(head_end(b"ICY 200 OK\na: b\n\r\nabcd"), Some((15, 18)));
    assert_eq!(head_end(b"ICY 200 OK\n\nab\r\n\r\n"), Some((10, 12)));
    assert_eq!(head_end(b"ICY 200 OK\r\na: b\r\n"), None);
}

#[tokio::test]
async fn a_picture_is_fetched_after_a_redirect() {
    let server = serve(&[
        (
            "/old.png",
            reply(
                "HTTP/1.1 302 Found\nLocation: /logo.png\nContent-Length: 0",
                b"",
            ),
        ),
        (
            "/logo.png",
            reply("HTTP/1.1 200 OK\nContent-Length: 4", b"\x89PNG"),
        ),
    ])
    .await;
    let url = Url::parse(&server.url("/old.png")).unwrap();
    assert_eq!(picture(&url).await.unwrap(), b"\x89PNG");
}

#[tokio::test]
async fn a_missing_picture_tells_the_status_without_its_link() {
    let server = serve(&[]).await;
    let url = Url::parse(&server.url("/logo.png?token=secret")).unwrap();
    assert_eq!(
        picture(&url).await.unwrap_err(),
        "the server answered with status 404"
    );
}

#[tokio::test]
async fn a_picture_on_a_private_network_is_never_fetched() {
    let server = serve(&[(
        "/logo.png",
        reply("HTTP/1.1 200 OK\nContent-Length: 4", b"\x89PNG"),
    )])
    .await;
    let link = server.url("/logo.png").replace("127.0.0.1", "localhost");
    let err = picture(&Url::parse(&link).unwrap()).await.unwrap_err();
    assert_eq!(err, "the link points to a private network");
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_picture_that_redirects_to_a_private_address_is_never_fetched() {
    let private = serve(&[(
        "/logo.png",
        reply("HTTP/1.1 200 OK\nContent-Length: 4", b"\x89PNG"),
    )])
    .await;
    let target = private.url("/logo.png").replace("127.0.0.1", "localhost");
    let server = serve(&[(
        "/old.png",
        reply(
            &format!("HTTP/1.1 302 Found\nLocation: {target}\nContent-Length: 0"),
            b"",
        ),
    )])
    .await;
    let url = Url::parse(&server.url("/old.png")).unwrap();
    assert_eq!(
        picture(&url).await.unwrap_err(),
        "the link points to a private network"
    );
    assert!(private.requests().is_empty());
}

#[tokio::test]
async fn a_picture_over_10_mb_is_not_kept() {
    let body = vec![0u8; 10 * 1024 * 1024 + 1];
    let head = format!("HTTP/1.1 200 OK\nContent-Length: {}", body.len());
    let server = serve(&[("/logo.png", reply(&head, &body))]).await;
    let url = Url::parse(&server.url("/logo.png")).unwrap();
    assert_eq!(picture(&url).await.unwrap_err(), "larger than 10 MB");
}

#[tokio::test]
async fn a_picture_that_never_ends_times_out() {
    let server = serve(&[(
        "/logo.png",
        reply("HTTP/1.1 200 OK\nContent-Type: image/png", b"").trickling_every(100),
    )])
    .await;
    let url = Url::parse(&server.url("/logo.png")).unwrap();
    assert_eq!(
        picture(&url).await.unwrap_err(),
        "the server did not answer in time"
    );
}
