use std::{
    io::{self, Read},
    net::IpAddr,
    time::{Duration, Instant},
};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use url::Url;

use super::{Server, reply, serve};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{
        Location, QueryType, TrackRef,
        radio::{
            Icy, Kind, NowPlaying, RadioError, is_public, kind, open, playlist_entry, resolve,
            station,
        },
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

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    pairs
        .iter()
        .map(|(name, value)| {
            (
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            )
        })
        .collect()
}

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
        Ok(Kind::Pls)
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
                Ok(Kind::M3u)
            ),
            "{content_type}"
        );
    }
}

#[test]
fn a_playlist_with_a_plain_type_is_told_by_its_name() {
    assert!(matches!(
        kind_of("/listen.PLS", &[("content-type", "text/plain")]),
        Ok(Kind::Pls)
    ));
    assert!(matches!(
        kind_of(
            "/listen.m3u",
            &[("content-type", "application/octet-stream")]
        ),
        Ok(Kind::M3u)
    ));
    assert!(matches!(kind_of("/listen.m3u8", &[]), Ok(Kind::M3u)));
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

fn entry(text: &str, kind: Kind) -> Result<String, RadioError> {
    let base = Url::parse("https://radio.example/dir/listen.pls").unwrap();
    playlist_entry(text, kind, &base).map(String::from)
}

#[test]
fn a_pls_gives_its_first_file() {
    let pls = "[playlist]\nNumberOfEntries=2\nfile1=https://a.example/live\nTitle1=A\nFile2=https://b.example/live\n";
    assert_eq!(entry(pls, Kind::Pls).unwrap(), "https://a.example/live");
    assert_eq!(
        entry(
            "\u{feff}[playlist]\r\nFile1 = http://a.example:8000/;\r\n",
            Kind::Pls
        )
        .unwrap(),
        "http://a.example:8000/;"
    );
}

#[test]
fn an_m3u_gives_its_first_link() {
    let m3u = "#EXTM3U\n#EXTINF:-1,Station\n\nhttps://a.example/live\nhttps://b.example/live\n";
    assert_eq!(entry(m3u, Kind::M3u).unwrap(), "https://a.example/live");
}

#[test]
fn a_relative_entry_is_read_against_the_playlist() {
    assert_eq!(
        entry("live.mp3\n", Kind::M3u).unwrap(),
        "https://radio.example/dir/live.mp3"
    );
    assert_eq!(
        entry("[playlist]\nFile1=/live\n", Kind::Pls).unwrap(),
        "https://radio.example/live"
    );
}

#[test]
fn an_hls_playlist_is_refused() {
    let hls = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH=128000\nchunks.m3u8\n";
    assert!(matches!(entry(hls, Kind::M3u), Err(RadioError::Hls)));
}

#[test]
fn a_playlist_without_a_web_link_has_no_stream() {
    for (text, kind) in [
        ("", Kind::M3u),
        ("#EXTM3U\n# only comments\n", Kind::M3u),
        ("file:///etc/passwd\n", Kind::M3u),
        ("[playlist]\nFile1=file:///etc/passwd\n", Kind::Pls),
        ("[playlist]\nTitle1=x\n", Kind::Pls),
        ("javascript:alert(1)\n", Kind::M3u),
    ] {
        assert!(
            matches!(entry(text, kind), Err(RadioError::EmptyPlaylist)),
            "{text}"
        );
    }
}

fn block(text: &[u8]) -> Vec<u8> {
    let length = text.len().div_ceil(16);
    let mut block = vec![u8::try_from(length).unwrap()];
    block.extend_from_slice(text);
    block.resize(1 + length * 16, 0);
    block
}

fn icy_stream(title: &[u8]) -> Vec<u8> {
    let mut data = b"abcd".to_vec();
    data.extend(block(title));
    data.extend_from_slice(b"efgh");
    data.push(0);
    data.extend_from_slice(b"ijkl");
    data
}

fn fed(metaint: Option<usize>, data: &[u8], step: usize) -> (Vec<u8>, Option<String>) {
    let mut icy = Icy::new(metaint);
    let now = NowPlaying::default();
    let mut audio = Vec::new();
    for part in data.chunks(step) {
        icy.feed(part, &mut audio, &now);
    }
    (audio, now.get())
}

#[test]
fn metadata_is_cut_out_and_its_title_kept() {
    let data = icy_stream(b"StreamTitle='Artist - Title';StreamUrl='';");
    for step in [1, 3, 5, 16, data.len()] {
        assert_eq!(
            fed(Some(4), &data, step),
            (b"abcdefghijkl".to_vec(), Some("Artist - Title".to_owned())),
            "{step}"
        );
    }
}

#[test]
fn a_title_keeps_its_apostrophes() {
    let data = icy_stream(b"StreamTitle='Guns N' Roses - Don't Cry';");
    assert_eq!(
        fed(Some(4), &data, 7).1.as_deref(),
        Some("Guns N' Roses - Don't Cry")
    );
    let data = icy_stream(b"StreamTitle='No end'");
    assert_eq!(fed(Some(4), &data, 7).1.as_deref(), Some("No end"));
}

#[test]
fn an_empty_title_clears_it_and_a_block_without_one_keeps_it() {
    let mut data = icy_stream(b"StreamTitle='First';");
    data.extend_from_slice(&block(b"StreamUrl='x';"));
    data.extend_from_slice(b"mnop");
    assert_eq!(fed(Some(4), &data, 1).1.as_deref(), Some("First"));
    let mut data = icy_stream(b"StreamTitle='First';");
    data.extend_from_slice(&block(b"StreamTitle='';"));
    assert_eq!(fed(Some(4), &data, 1).1, None);
}

#[test]
fn a_latin1_title_is_read() {
    let data = icy_stream(b"StreamTitle='Caf\xe9 del Mar';");
    assert_eq!(
        fed(Some(4), &data, 4).1.as_deref(),
        Some("Caf\u{e9} del Mar")
    );
}

#[test]
fn a_title_loses_control_characters_and_its_excess() {
    let data = icy_stream(b"StreamTitle='\x1b[31mRed\x07 ';");
    assert_eq!(fed(Some(4), &data, 4).1.as_deref(), Some("[31mRed"));
    let long = format!("StreamTitle='{}';", "x".repeat(300));
    let data = icy_stream(long.as_bytes());
    assert_eq!(
        fed(Some(4), &data, 64).1.map(|title| title.len()),
        Some(200)
    );
}

#[test]
fn without_metadata_everything_is_audio() {
    let data = icy_stream(b"StreamTitle='x';");
    assert_eq!(fed(None, &data, 3), (data.clone(), None));
    assert_eq!(fed(Some(0), &data, 3), (data.clone(), None));
    assert_eq!(fed(Some(2 * 1024 * 1024), &data, 3), (data, None));
}

fn station_of(stream: &str, pairs: &[(&str, &str)]) -> TrackRef {
    station(Url::parse(stream).unwrap(), &headers(pairs))
}

fn page(track: &TrackRef) -> Option<String> {
    track.location.page()
}

#[test]
fn a_station_is_named_and_links_its_page() {
    let track = station_of(
        "https://stream.example/live?token=secret",
        &[
            ("icy-name", " Test FM "),
            ("icy-url", "https://test.example/"),
        ],
    );
    assert_eq!(track.title, "Test FM");
    assert_eq!(track.artist, None);
    assert_eq!(track.duration, None);
    assert!(track.location.is_live());
    assert_eq!(track.location.source_name(), "radio");
    assert_eq!(page(&track).as_deref(), Some("https://test.example/"));
}

#[test]
fn a_station_without_a_name_is_named_by_its_host() {
    for pairs in [
        &[][..],
        &[("icy-name", "  ")][..],
        &[("icy-name", "\t")][..],
    ] {
        let track = station_of("https://stream.example:8000/live?token=secret", pairs);
        assert_eq!(track.title, "stream.example");
        assert_eq!(page(&track), None);
    }
}

#[test]
fn a_page_without_a_scheme_is_read_as_http() {
    let track = station_of(
        "https://stream.example/live",
        &[("icy-url", "www.test.example")],
    );
    assert_eq!(page(&track).as_deref(), Some("http://www.test.example/"));
}

#[test]
fn a_page_that_is_the_stream_or_not_a_web_page_is_left_out() {
    for icy_url in [
        "https://stream.example/live",
        "http://stream.example/live?other=1",
        "javascript:alert(1)",
        "ftp://test.example/",
        "",
    ] {
        let track = station_of(
            "https://stream.example/live?token=secret",
            &[("icy-url", icy_url)],
        );
        assert_eq!(page(&track), None, "{icy_url}");
    }
}

#[test]
fn a_station_never_shows_its_stream_link() {
    let track = station_of(
        "https://stream.example/private/path?rj-tok=secret",
        &[("icy-name", "Test FM")],
    );
    let shown = format!("{track:?}");
    assert!(shown.contains("stream.example"), "{shown}");
    assert!(!shown.contains("secret"), "{shown}");
    assert!(!shown.contains("private"), "{shown}");
}

const STREAM: &str = "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-name: Test FM\nicy-url: https://test.example/\nicy-metaint: 4";

async fn found(link: &str) -> Result<TrackRef, RadioError> {
    let query = QueryType::Link(Url::parse(link).unwrap());
    resolve(&query).await.map(|found| {
        assert_eq!(found.tracks.len(), 1);
        assert_eq!(found.playlist, None);
        found.tracks.into_iter().next().unwrap()
    })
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
                b"#EXTM3U\n#EXT-X-TARGETDURATION:6\nseg1.ts\n",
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
    let body = vec![b'#'; 70 * 1024];
    let server = serve(&[(
        "/big.m3u",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl", &body),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/big.m3u")).await,
        Err(RadioError::NotStream)
    ));
}

#[tokio::test]
async fn a_silent_server_times_out() {
    let server = serve(&[("/live", reply("", b"").silent())]).await;
    let started = Instant::now();
    assert!(matches!(
        found(&server.url("/live")).await,
        Err(RadioError::Timeout)
    ));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn an_old_shoutcast_answer_cannot_be_read() {
    let server = serve(&[(
        "/;",
        reply(
            "ICY 200 OK\nicy-name: Old FM\nContent-Type: audio/mpeg",
            b"abcd",
        )
        .stalling(),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/;")).await,
        Err(RadioError::Connect(_))
    ));
}

#[tokio::test]
async fn a_radio_has_no_search() {
    let query = QueryType::Phrase("jazz".to_owned());
    assert!(matches!(resolve(&query).await, Err(RadioError::NoSearch)));
}

async fn opened(server: &Server, path: &str, stop: &Stopper) -> (Box<dyn Read + Send>, NowPlaying) {
    let track = found(&server.url(path)).await.unwrap();
    let Location::Radio(station) = &track.location else {
        panic!("not a radio: {track:?}");
    };
    let (input, now) = open(station, stop).unwrap();
    let AudioInput::Stream(reader) = input else {
        panic!("a radio is a stream");
    };
    (reader, now)
}

async fn read_all(mut reader: Box<dyn Read + Send>) -> (Vec<u8>, io::Result<usize>) {
    tokio::task::spawn_blocking(move || {
        let mut data = Vec::new();
        let mut buf = [0u8; 3];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return (data, Ok(0)),
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(err) => return (data, Err(err)),
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn the_stream_plays_without_its_metadata() {
    let body = icy_stream(b"StreamTitle='Artist - Title';");
    let server = serve(&[(
        "/live",
        reply(&format!("{STREAM}\nConnection: close"), &body),
    )])
    .await;
    let (reader, now) = opened(&server, "/live", &Stopper::new()).await;
    let (data, end) = read_all(reader).await;
    assert_eq!(data, b"abcdefghijkl");
    assert_eq!(end.unwrap(), 0);
    assert_eq!(now.get().as_deref(), Some("Artist - Title"));
}

#[tokio::test]
async fn a_stalled_stream_fails_as_stalled() {
    let server = serve(&[("/live", reply(STREAM, b"abcd").stalling())]).await;
    let (reader, _) = opened(&server, "/live", &Stopper::new()).await;
    let (data, end) = read_all(reader).await;
    assert_eq!(data, b"abcd");
    let err = end.unwrap_err();
    let err = err.get_ref().unwrap().downcast_ref::<RadioError>().unwrap();
    assert!(matches!(err, RadioError::Stalled), "{err:?}");
}

#[tokio::test]
async fn a_stream_not_read_goes_on_without_what_it_missed() {
    let body: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let server = serve(&[(
        "/live",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/mpeg", &body).stalling(),
    )])
    .await;
    let (reader, _) = opened(&server, "/live", &Stopper::new()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (data, end) = read_all(reader).await;
    assert!(!data.is_empty());
    assert!(data.len() < body.len(), "{}", data.len());
    let err = end.unwrap_err();
    let err = err.get_ref().unwrap().downcast_ref::<RadioError>().unwrap();
    assert!(matches!(err, RadioError::Stalled), "{err:?}");
}

#[tokio::test]
async fn a_stopped_stream_ends_its_input_at_once() {
    let server = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let stop = Stopper::new();
    let (reader, _) = opened(&server, "/live", &stop).await;
    let started = Instant::now();
    stop.stop();
    let (data, end) = read_all(reader).await;
    assert!(data.is_empty());
    assert_eq!(end.unwrap(), 0);
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
#[ignore = "reaches a real station over the network"]
async fn real_station_plays_with_its_song() {
    let (reader, now) = {
        let track = found("https://somafm.com/groovesalad.pls").await.unwrap();
        assert!(!track.title.is_empty());
        let Location::Radio(station) = &track.location else {
            panic!("not a radio");
        };
        let (input, now) = open(station, &Stopper::new()).unwrap();
        let AudioInput::Stream(reader) = input else {
            panic!("a radio is a stream");
        };
        (reader, now)
    };
    let audio = tokio::task::spawn_blocking(move || {
        let mut audio = vec![0u8; 256 * 1024];
        let mut reader = reader;
        reader.read_exact(&mut audio).map(|()| audio)
    })
    .await
    .unwrap()
    .unwrap();
    let path = std::env::var_os("RADIO_SAMPLE");
    if let Some(path) = path {
        std::fs::write(path, &audio).unwrap();
    }
    assert!(now.get().is_some());
}
