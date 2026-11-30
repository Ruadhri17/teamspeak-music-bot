use secrecy::SecretString;

use crate::secrets::{Proxy, Secret};

fn proxy(url: &str) -> Proxy {
    try_proxy(url).unwrap()
}

fn try_proxy(url: &str) -> Result<Proxy, &'static str> {
    Proxy::try_from(Secret::try_from(SecretString::from(url)).unwrap())
}

#[test]
fn schemes_yt_dlp_knows_are_accepted() {
    for url in [
        "socks5h://127.0.0.1:1080",
        "socks5://user:pass@proxy.example:1080",
        "socks4a://127.0.0.1:1080",
        "socks4://127.0.0.1:1080",
        "http://127.0.0.1:8080/",
        "https://[::1]:8443",
    ] {
        assert!(try_proxy(url).is_ok(), "{url}");
    }
}

#[test]
fn other_urls_are_rejected() {
    for url in [
        "127.0.0.1:1080",
        "ftp://127.0.0.1:21",
        "socks5h://",
        "http://127.0.0.1:8080/path",
        "http://127.0.0.1:8080/?a=b",
        "http://127.0.0.1:8080/#top",
        "not a url",
    ] {
        assert!(try_proxy(url).is_err(), "{url}");
    }
}

#[test]
fn the_log_sees_no_credentials() {
    let with_password = proxy("socks5h://bot:hunter2-very-secret@vpn.example:1080");
    assert_eq!(with_password.redacted(), "socks5h://vpn.example:1080");
    assert_eq!(
        format!("{with_password:?}"),
        r#"Proxy("socks5h://vpn.example:1080")"#
    );
    assert_eq!(proxy("http://127.0.0.1").redacted(), "http://127.0.0.1");
}

#[test]
fn redact_removes_the_url_and_the_credentials() {
    let proxy = proxy("socks5h://bot:hunter2-very-secret@vpn.example:1080");
    assert_eq!(
        proxy.redact("ERROR: socks5h://bot:hunter2-very-secret@vpn.example:1080 refused"),
        "ERROR: socks5h://vpn.example:1080 refused"
    );
    assert_eq!(
        proxy.redact("ERROR: proxy bot:hunter2-very-secret refused"),
        "ERROR: proxy [REDACTED] refused"
    );
    assert_eq!(proxy.redact("ERROR: timed out"), "ERROR: timed out");
}

#[test]
fn redact_removes_the_password_alone_also_decoded() {
    let encoded = proxy("socks5h://bot:p%40ss-w0rd%21@vpn.example:1080");
    assert_eq!(
        encoded.redact("auth p%40ss-w0rd%21 and p@ss-w0rd! failed"),
        "auth [REDACTED] and [REDACTED] failed"
    );
}

#[test]
fn only_an_http_proxy_reaches_ffmpeg() {
    assert!(proxy("http://127.0.0.1:8080").reaches_ffmpeg());
    for url in [
        "https://127.0.0.1:8443",
        "socks5h://127.0.0.1:1080",
        "socks5://127.0.0.1:1080",
        "socks4://127.0.0.1:1080",
    ] {
        assert!(!proxy(url).reaches_ffmpeg(), "{url}");
    }
}
