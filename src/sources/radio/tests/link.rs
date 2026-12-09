use std::time::{Duration, Instant};

use url::Url;

use super::{Reply, STREAM, found, headers, page, reply, serve};
use crate::sources::radio::{
    RadioError, hls,
    link::{Format, Kind, kind, playlist_entries},
};

fn kind_of(path: &str, pairs: &[(&str, &str)]) -> Result<Kind, RadioError> {
    kind(
        &Url::parse(&format!("https://radio.example{path}")).unwrap(),
        &headers(pairs),
    )
}

#[test]
fn audio_and_ogg_are_streams() {
    for content_type in [
        "audio/mpeg",
        "audio/aacp",
        "audio/aac",
        "audio/ogg",
        "application/ogg",
        "Audio/MPEG; charset=utf-8",
    ] {
        assert!(
            matches!(
                kind_of("/live", &[("content-type", content_type)]),
                Ok(Kind::Stream)
            ),
            "{content_type}"
        );
    }
}

#[test]
fn an_icy_header_makes_any_type_a_stream() {
    assert!(matches!(
        kind_of(
            "/",
            &[
                ("content-type", "application/octet-stream"),
                ("icy-name", "x")
            ]
        ),
        Ok(Kind::Stream)
    ));
    assert!(matches!(
        kind_of("/", &[("icy-metaint", "16000")]),
        Ok(Kind::Stream)
    ));
}

#[test]
fn playlists_are_told_by_their_type() {
    assert!(matches!(
        kind_of("/a", &[("content-type", "audio/x-scpls")]),
        Ok(Kind::Playlist(Format::Pls))
    ));
    for content_type in [
        "audio/x-mpegurl",
        "audio/mpegurl",
        "application/x-mpegurl",
        "application/vnd.apple.mpegurl",
    ] {
        assert!(
            matches!(
                kind_of("/a", &[("content-type", content_type)]),
                Ok(Kind::Playlist(Format::M3u))
            ),
            "{content_type}"
        );
    }
}

#[test]
fn a_playlist_with_a_plain_type_is_told_by_its_name() {
    assert!(matches!(
        kind_of("/listen.PLS", &[("content-type", "text/plain")]),
        Ok(Kind::Playlist(Format::Pls))
    ));
    assert!(matches!(
        kind_of(
            "/listen.m3u",
            &[("content-type", "application/octet-stream")]
        ),
        Ok(Kind::Playlist(Format::M3u))
    ));
    assert!(matches!(
        kind_of("/listen.m3u8", &[]),
        Ok(Kind::Playlist(Format::M3u))
    ));
}

#[test]
fn a_page_is_no_stream() {
    assert!(matches!(
        kind_of("/", &[("content-type", "text/html")]),
        Err(RadioError::NotStream)
    ));
    assert!(matches!(
        kind_of("/listen.pls", &[("content-type", "text/html")]),
        Err(RadioError::NotStream)
    ));
    assert!(matches!(kind_of("/", &[]), Err(RadioError::NotStream)));
}

#[test]
fn audio_with_a_length_is_a_file() {
    assert!(matches!(
        kind_of(
            "/song.mp3",
            &[
                ("content-type", "audio/mpeg"),
                ("content-length", "4000000")
            ]
        ),
        Err(RadioError::File)
    ));
    assert!(matches!(
        kind_of(
            "/live",
            &[
                ("content-type", "audio/mpeg"),
                ("content-length", "4000000"),
                ("icy-name", "x")
            ]
        ),
        Ok(Kind::Stream)
    ));
}

fn entries(text: &str, format: Format) -> Result<Vec<String>, RadioError> {
    let base = Url::parse("https://radio.example/dir/listen.pls").unwrap();
    playlist_entries(text, format, &base).map(|urls| urls.into_iter().map(String::from).collect())
}

fn entry(text: &str, format: Format) -> Result<String, RadioError> {
    entries(text, format).map(|urls| urls[0].clone())
}

#[test]
fn a_pls_gives_its_first_file() {
    let pls = "[playlist]\nNumberOfEntries=2\nfile1=https://a.example/live\nTitle1=A\nFile2=https://b.example/live\n";
    assert_eq!(entry(pls, Format::Pls).unwrap(), "https://a.example/live");
    assert_eq!(
        entry(
            "\u{feff}[playlist]\r\nFile1 = http://a.example:8000/;\r\n",
            Format::Pls
        )
        .unwrap(),
        "http://a.example:8000/;"
    );
}

#[test]
fn an_m3u_gives_its_first_link() {
    let m3u = "#EXTM3U\n#EXTINF:-1,Station\n\nhttps://a.example/live\nhttps://b.example/live\n";
    assert_eq!(entry(m3u, Format::M3u).unwrap(), "https://a.example/live");
}

#[test]
fn a_relative_entry_is_read_against_the_playlist() {
    assert_eq!(
        entry("live.mp3\n", Format::M3u).unwrap(),
        "https://radio.example/dir/live.mp3"
    );
    assert_eq!(
        entry("[playlist]\nFile1=/live\n", Format::Pls).unwrap(),
        "https://radio.example/live"
    );
}

#[test]
fn a_playlist_without_a_web_link_has_no_stream() {
    for (text, kind) in [
        ("", Format::M3u),
        ("#EXTM3U\n# only comments\n", Format::M3u),
        ("file:///etc/passwd\n", Format::M3u),
        ("[playlist]\nFile1=file:///etc/passwd\n", Format::Pls),
        ("[playlist]\nTitle1=x\n", Format::Pls),
        ("javascript:alert(1)\n", Format::M3u),
    ] {
        assert!(
            matches!(entry(text, kind), Err(RadioError::EmptyPlaylist)),
            "{text}"
        );
    }
}

#[tokio::test]
async fn a_stream_link_gives_its_station() {
    let server = serve(&[("/live?token=secret", reply(STREAM, b"abcd").stalling())]).await;
    let track = found(&server.url("/live?token=secret")).await.unwrap();
    assert_eq!(track.title, "Test FM");
    assert_eq!(page(&track).as_deref(), Some("https://test.example/"));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].to_ascii_lowercase().contains("icy-metadata: 1"),
        "{}",
        requests[0]
    );
}

#[tokio::test]
async fn a_playlist_leads_to_its_stream() {
    let server = serve(&[
        (
            "/listen.pls",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-scpls",
                b"[playlist]\nFile1=/live\n",
            ),
        ),
        ("/live", reply(STREAM, b"").stalling()),
    ])
    .await;
    let track = found(&server.url("/listen.pls")).await.unwrap();
    assert_eq!(track.title, "Test FM");
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn answers_that_are_no_stream_are_refused() {
    let server = serve(&[
        (
            "/page",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: text/html\nContent-Length: 2",
                b"hi",
            ),
        ),
        (
            "/song.mp3",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nContent-Length: 4",
                b"abcd",
            ),
        ),
        (
            "/hls.m3u8",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: application/vnd.apple.mpegurl",
                b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MAP:URI=\"init.mp4\"\nseg1.m4s\n",
            ),
        ),
        (
            "/outer.m3u",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl",
                b"/inner.m3u\n",
            ),
        ),
        (
            "/inner.m3u",
            reply("HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl", b"/live\n"),
        ),
        (
            "/empty.pls",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-scpls",
                b"[playlist]\n",
            ),
        ),
    ])
    .await;
    assert!(matches!(
        found(&server.url("/page")).await,
        Err(RadioError::NotStream)
    ));
    assert!(matches!(
        found(&server.url("/song.mp3")).await,
        Err(RadioError::File)
    ));
    assert!(matches!(
        found(&server.url("/hls.m3u8")).await,
        Err(RadioError::Hls)
    ));
    assert!(matches!(
        found(&server.url("/outer.m3u")).await,
        Err(RadioError::NestedPlaylist)
    ));
    assert!(matches!(
        found(&server.url("/empty.pls")).await,
        Err(RadioError::EmptyPlaylist)
    ));
    assert!(matches!(
        found(&server.url("/missing")).await,
        Err(RadioError::Status(404))
    ));
}

#[tokio::test]
async fn a_huge_playlist_is_refused() {
    let server = serve(&[
        (
            "/big.pls",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-scpls",
                &vec![b'#'; 70 * 1024],
            ),
        ),
        (
            "/big.m3u",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl",
                &vec![b'#'; hls::MAX_PLAYLIST + 1],
            ),
        ),
    ])
    .await;
    for path in ["/big.pls", "/big.m3u"] {
        assert!(matches!(
            found(&server.url(path)).await,
            Err(RadioError::NotStream)
        ));
    }
}

#[tokio::test]
async fn an_old_shoutcast_station_is_found() {
    let server = serve(&[(
        "/;",
        reply(
            "ICY 200 OK\nicy-name: Old FM\nicy-url: https://old.example/\nContent-Type: audio/mpeg",
            b"abcd",
        )
        .stalling(),
    )])
    .await;
    let track = found(&server.url("/;")).await.unwrap();
    assert_eq!(track.title, "Old FM");
    assert_eq!(page(&track).as_deref(), Some("https://old.example/"));
}

#[tokio::test]
async fn an_old_shoutcast_stream_of_a_playlist_is_found() {
    let server = serve(&[
        (
            "/listen.pls",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-scpls",
                b"[playlist]\nFile1=/;\n",
            ),
        ),
        ("/;", reply("ICY 200 OK\nicy-name: Old FM", b"").stalling()),
    ])
    .await;
    let track = found(&server.url("/listen.pls")).await.unwrap();
    assert_eq!(track.title, "Old FM");
}

#[tokio::test]
async fn an_old_shoutcast_station_behind_a_redirect_is_found() {
    let server = serve(&[
        (
            "/old",
            reply("HTTP/1.1 302 Found\nLocation: /;\nContent-Length: 0", b""),
        ),
        ("/;", reply("ICY 200 OK\nicy-name: Old FM", b"").stalling()),
    ])
    .await;
    let track = found(&server.url("/old")).await.unwrap();
    assert_eq!(track.title, "Old FM");
}

#[tokio::test]
async fn an_old_shoutcast_playlist_keeps_its_first_bytes() {
    let mut data = b"ICY 200 OK\nContent-Type: audio/x-scpls\n\n".to_vec();
    data.extend_from_slice(b"[playlist]\nFile1=/;\n");
    let server = serve(&[
        ("/listen.pls", Reply::raw_in_pieces(&data, data.len())),
        ("/;", reply("ICY 200 OK\nicy-name: Old FM", b"").stalling()),
    ])
    .await;
    let track = found(&server.url("/listen.pls")).await.unwrap();
    assert_eq!(track.title, "Old FM");
}

#[tokio::test]
async fn an_old_shoutcast_error_without_its_end_is_its_status() {
    let server = serve(&[(
        "/;",
        Reply::raw_in_pieces(b"ICY 401 Service Unavailable\r\n", 64),
    )])
    .await;
    let err = found(&server.url("/;")).await.unwrap_err();
    assert!(matches!(err, RadioError::Status(401)), "{err:?}");
}

#[tokio::test]
async fn an_old_shoutcast_head_cut_short_ends() {
    let server = serve(&[(
        "/;",
        Reply::raw_in_pieces(b"ICY 200 OK\r\nicy-name: Old FM\r\n", 64),
    )])
    .await;
    let err = found(&server.url("/;")).await.unwrap_err();
    assert!(matches!(err, RadioError::Ended), "{err:?}");
}

#[tokio::test]
async fn another_protocol_fails_at_once() {
    for reply in [
        Reply::raw_in_pieces(b"SSH-2.0-OpenSSH_9.6\r\n", 64),
        Reply::raw_in_pieces(b"SSH-2.0-OpenSSH_9.6\r\n", 64).trickling_every(100),
    ] {
        let server = serve(&[("/", reply)]).await;
        let started = Instant::now();
        let err = found(&server.url("/")).await.unwrap_err();
        assert!(matches!(err, RadioError::BadAnswer), "{err:?}");
        assert!(err.is_failure());
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}

#[tokio::test]
async fn an_old_shoutcast_head_shares_the_time_of_its_answer() {
    let head = b"ICY 200 OK\nicy-name: Old FM\nContent-Type: audio/mpeg\n\n";
    let server = serve(&[(
        "/;",
        Reply::raw_in_pieces(head, head.len().div_ceil(2)).apart(700),
    )])
    .await;
    let err = found(&server.url("/;")).await.unwrap_err();
    assert!(matches!(err, RadioError::Timeout), "{err:?}");
}

#[tokio::test]
async fn a_broken_metaint_of_an_old_shoutcast_head_is_refused() {
    let server = serve(&[(
        "/;",
        Reply::raw_in_pieces(
            b"ICY 200 OK\r\nicy-name: Old FM\r\nicy-metaint: 4\x01\r\n\r\nabcd",
            64,
        ),
    )])
    .await;
    let err = found(&server.url("/;")).await.unwrap_err();
    assert!(matches!(err, RadioError::BadMetadata), "{err:?}");
}

#[tokio::test]
async fn an_old_shoutcast_error_is_its_status() {
    let server = serve(&[(
        "/;",
        reply("ICY 401 Service Unavailable\nicy-name: Old FM", b""),
    )])
    .await;
    let err = found(&server.url("/;")).await.unwrap_err();
    assert!(matches!(err, RadioError::Status(401)), "{err:?}");
}

#[tokio::test]
async fn an_answer_without_a_status_code_cannot_be_read() {
    for head in [
        "SOURCE /live\nContent-Type: audio/mpeg",
        "ICY OK\nicy-name: Old FM",
    ] {
        let server = serve(&[("/;", reply(head, b"abcd").stalling())]).await;
        let err = found(&server.url("/;")).await.unwrap_err();
        assert!(matches!(err, RadioError::BadAnswer), "{head}: {err:?}");
    }
}

#[tokio::test]
async fn an_oversized_old_shoutcast_head_is_refused() {
    let head = format!("ICY 200 OK\nicy-notice: {}", "a".repeat(20 * 1024));
    let server = serve(&[("/;", reply(&head, b"abcd").stalling())]).await;
    let err = found(&server.url("/;")).await.unwrap_err();
    assert!(matches!(err, RadioError::BadAnswer), "{err:?}");
}

#[test]
fn a_playlist_gives_its_streams_in_order() {
    let pls = "[playlist]\nFile1=https://a.example/live\nFile2=https://b.example/live\nFile3=ftp://c.example/\n";
    assert_eq!(
        entries(pls, Format::Pls).unwrap(),
        ["https://a.example/live", "https://b.example/live"]
    );
    let many: String = (0..9).map(|i| format!("https://{i}.example/\n")).collect();
    assert_eq!(entries(&many, Format::M3u).unwrap().len(), 5);
}

#[tokio::test]
async fn a_dead_stream_of_a_playlist_is_skipped() {
    let server = serve(&[
        (
            "/listen.m3u",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl",
                b"/dead\n/page\n/live\n",
            ),
        ),
        (
            "/page",
            reply(
                "HTTP/1.1 200 OK\nContent-Type: text/html\nContent-Length: 2",
                b"hi",
            ),
        ),
        ("/live", reply(STREAM, b"").stalling()),
    ])
    .await;
    assert_eq!(
        found(&server.url("/listen.m3u")).await.unwrap().title,
        "Test FM"
    );
    let failed = serve(&[(
        "/listen.m3u",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl",
            b"/dead\n/gone\n",
        ),
    )])
    .await;
    assert!(matches!(
        found(&failed.url("/listen.m3u")).await,
        Err(RadioError::Status(404))
    ));
}

#[tokio::test]
async fn a_slow_playlist_cannot_hold_a_lookup() {
    let server = serve(&[(
        "/slow.pls",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/x-scpls", b"").trickling(),
    )])
    .await;
    let started = Instant::now();
    assert!(matches!(
        found(&server.url("/slow.pls")).await,
        Err(RadioError::Timeout)
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_playlist_entry_on_a_private_address_is_refused() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let pls = format!("[playlist]\nFile1=http://127.0.0.1:{port}/live\n");
    let server = serve(&[(
        "/listen.pls",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/x-scpls",
            pls.as_bytes(),
        ),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/listen.pls")).await,
        Err(RadioError::Private)
    ));
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}
