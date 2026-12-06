use std::{
    io::{self, Read},
    net::IpAddr,
    time::{Duration, Instant},
};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::net::SocketAddr;
use url::Url;

use super::{Reply, Server, TEST_PORTS, reply, serve};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{
        Location, QueryType, SearchKind, TrackRef,
        radio::{
            Blocked, Format, Icy, Kind, Listing, NowPlaying, RadioError, is_public, kind, metaint,
            open, own_addresses, playlist_entries, public_only, reachable, resolve, search,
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
fn an_hls_playlist_is_refused() {
    let hls = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH=128000\nchunks.m3u8\n";
    assert!(matches!(entry(hls, Format::M3u), Err(RadioError::Hls)));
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
    assert_eq!(fed(None, &data, data.len()), (data, None));
}

fn station_of(stream: &str, pairs: &[(&str, &str)]) -> TrackRef {
    station(Url::parse(stream).unwrap(), &headers(pairs), None).unwrap()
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
    resolve(&query, SearchKind::Track).await.map(|found| {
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
    let server = serve(&[("/live", Reply::silent())]).await;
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
async fn a_radio_search_finds_no_albums_or_playlists() {
    let query = QueryType::Phrase("jazz".to_owned());
    for kind in [SearchKind::Album, SearchKind::Playlist] {
        assert!(matches!(
            resolve(&query, kind).await,
            Err(RadioError::NoAlbums)
        ));
    }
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
    assert_eq!(now.get().as_deref(), Some("Artist - Title"));
    let err = end.unwrap_err();
    let err = err.get_ref().unwrap().downcast_ref::<RadioError>().unwrap();
    assert!(matches!(err, RadioError::Ended), "{err:?}");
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
    let body: Vec<u8> = (0..1900 * 1024).map(|i| (i % 251) as u8).collect();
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

#[test]
fn an_unusable_metaint_is_refused() {
    assert!(matches!(metaint(&headers(&[])), Ok(None)));
    assert!(matches!(
        metaint(&headers(&[("icy-metaint", " 16000 ")])),
        Ok(Some(16000))
    ));
    for value in ["0", "-1", "abc", "2097152", ""] {
        assert!(
            matches!(
                metaint(&headers(&[("icy-metaint", value)])),
                Err(RadioError::BadMetadata)
            ),
            "{value}"
        );
    }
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
fn a_long_or_placeholder_page_is_left_out() {
    let long = format!("https://test.example/{}", "a".repeat(300));
    for icy_url in [
        long.as_str(),
        "N/A",
        "none",
        "-",
        "https://test.example/[b]",
    ] {
        let track = station_of("https://stream.example/live", &[("icy-url", icy_url)]);
        assert_eq!(page(&track), None, "{icy_url}");
    }
    let track = station_of(
        "https://stream.example/live",
        &[("icy-url", "test.example:8080/home")],
    );
    assert_eq!(
        page(&track).as_deref(),
        Some("http://test.example:8080/home")
    );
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
async fn an_unusable_metaint_is_refused_at_lookup() {
    let server = serve(&[(
        "/live",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-metaint: lots",
            b"",
        )
        .stalling(),
    )])
    .await;
    assert!(matches!(
        found(&server.url("/live")).await,
        Err(RadioError::BadMetadata)
    ));
}

#[tokio::test]
async fn a_link_sending_faster_than_a_radio_is_a_file() {
    let body = vec![7u8; 8 * 1024 * 1024];
    let server = serve(&[(
        "/live",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/mpeg", &body).stalling(),
    )])
    .await;
    let (reader, _) = opened(&server, "/live", &Stopper::new()).await;
    let (data, end) = read_all(reader).await;
    assert!(data.len() < body.len(), "{}", data.len());
    let err = end.unwrap_err();
    let err = err.get_ref().unwrap().downcast_ref::<RadioError>().unwrap();
    assert!(matches!(err, RadioError::File), "{err:?}");
}

fn shown(err: &(dyn std::error::Error + 'static)) -> String {
    std::iter::successors(Some(err), |&err| err.source())
        .map(|err| format!("{err} {err:?}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn radio_failure(end: io::Result<usize>) -> RadioError {
    let err = end.unwrap_err();
    let err = err.into_inner().unwrap();
    *err.downcast::<RadioError>().unwrap()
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
async fn a_dropped_stream_never_shows_its_link() {
    let server = serve(&[(
        "/live?token=secret",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-name: Test FM\nContent-Length: 100",
            b"abcd",
        ),
    )])
    .await;
    let (reader, _) = opened(&server, "/live?token=secret", &Stopper::new()).await;
    let (_, end) = read_all(reader).await;
    let err = radio_failure(end);
    assert!(matches!(err, RadioError::Dropped(_)), "{err:?}");
    let text = shown(&err);
    assert!(!text.contains("secret"), "{text}");
}

#[tokio::test]
async fn a_name_that_leads_to_a_private_address_is_never_played() {
    let server = serve(&[("/live", reply(STREAM, b"abcd").stalling())]).await;
    let link = server.url("/live").replace("127.0.0.1", "localhost");
    let track = station(Url::parse(&link).unwrap(), &HeaderMap::new(), None).unwrap();
    let Location::Radio(station) = &track.location else {
        panic!("not a radio: {track:?}");
    };
    let (input, _) = open(station, &Stopper::new()).unwrap();
    let AudioInput::Stream(reader) = input else {
        panic!("a radio is a stream");
    };
    let (data, end) = read_all(reader).await;
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::Private));
    assert!(server.requests().is_empty());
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

#[tokio::test]
#[ignore = "run alone by the_log_names_only_the_host_of_a_radio"]
async fn a_radio_with_a_token_fails_into_the_log() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .init();
    let server = serve(&[
        (
            "/old?token=secret",
            reply(
                "HTTP/1.1 302 Found\nLocation: /live?token=secret\nContent-Length: 0",
                b"",
            ),
        ),
        ("/live?token=secret", reply(STREAM, b"abcd").stalling()),
        ("/gone?token=secret", reply("ICY 200 OK", b"")),
    ])
    .await;
    assert!(found(&server.url("/gone?token=secret")).await.is_err());
    let (reader, _) = opened(&server, "/old?token=secret", &Stopper::new()).await;
    let (_, end) = read_all(reader).await;
    assert!(end.is_err());
}

#[test]
fn the_log_names_only_the_host_of_a_radio() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "sources::tests::radio::a_radio_with_a_token_fails_into_the_log",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{text}");
    assert!(text.contains("the radio redirects to 127.0.0.1"), "{text}");
    assert!(
        text.contains("found the radio Test FM at 127.0.0.1"),
        "{text}"
    );
    assert!(
        text.contains("the radio at 127.0.0.1 failed: cannot reach the radio: "),
        "{text}"
    );
    assert!(
        text.contains("the radio at 127.0.0.1 failed: the radio stopped sending"),
        "{text}"
    );
    assert!(!text.contains("secret"), "{text}");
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
            "sources::tests::radio::a_radio_under_a_proxy_fails_on_its_own",
            "--exact",
            "--ignored",
        ])
        .env("HTTP_PROXY", &address)
        .env("http_proxy", &address)
        .env("ALL_PROXY", &address)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(proxy.accept().is_err());
}

#[tokio::test]
async fn a_station_that_now_sends_a_playlist_is_not_played() {
    let server = serve(&[(
        "/live",
        reply(
            "HTTP/1.1 200 OK\nContent-Type: audio/x-mpegurl\nConnection: close",
            b"http://a.example/x\n",
        ),
    )])
    .await;
    let track = station(
        Url::parse(&server.url("/live")).unwrap(),
        &HeaderMap::new(),
        None,
    )
    .unwrap();
    let Location::Radio(station) = &track.location else {
        panic!("not a radio: {track:?}");
    };
    let (input, _) = open(station, &Stopper::new()).unwrap();
    let AudioInput::Stream(reader) = input else {
        panic!("a radio is a stream");
    };
    let (data, end) = read_all(reader).await;
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::NotStream));
}

#[test]
fn a_page_on_the_host_of_the_stream_is_kept() {
    let track = station_of(
        "https://radio.example/live?token=secret",
        &[("icy-url", "https://radio.example/")],
    );
    assert_eq!(page(&track).as_deref(), Some("https://radio.example/"));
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
fn a_station_name_loses_control_characters() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "icy-name",
        HeaderValue::from_bytes(b"Test\x9b31m\tFM").unwrap(),
    );
    let track = station(
        Url::parse("https://stream.example/live").unwrap(),
        &headers,
        None,
    )
    .unwrap();
    assert_eq!(track.title, "Test31mFM");
}

#[test]
fn a_placeholder_name_or_title_is_none() {
    for name in ["-", " - ", "...", "|"] {
        let track = station_of("https://stream.example/live", &[("icy-name", name)]);
        assert_eq!(track.title, "stream.example", "{name}");
    }
    assert_eq!(
        station_of("https://stream.example/live", &[("icy-name", "357")]).title,
        "357"
    );
    let (_, title) = fed(Some(4), &icy_stream(b"StreamTitle=' - ';"), 3);
    assert_eq!(title, None);
}

fn listing(name: &str, url: &str, homepage: &str) -> Listing {
    Listing {
        name: name.to_owned(),
        url: url.to_owned(),
        homepage: homepage.to_owned(),
        ..Listing::default()
    }
}

#[test]
fn a_listed_name_and_page_come_before_the_stations_own() {
    let stream = Url::parse("https://stream.example/live").unwrap();
    let own = headers(&[("icy-name", "Own FM"), ("icy-url", "https://own.example/")]);
    let listed = listing("Listed FM", "", "https://listed.example/");
    let track = station(stream.clone(), &own, Some(&listed)).unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(page(&track).as_deref(), Some("https://listed.example/"));
    let placeholder = listing("-", "", "N/A");
    let track = station(stream, &own, Some(&placeholder)).unwrap();
    assert_eq!(track.title, "Own FM");
    assert_eq!(page(&track).as_deref(), Some("https://own.example/"));
}

const SEARCH: &str =
    "/json/stations/search?name=test+fm&limit=10&hidebroken=true&order=clickcount&reverse=true";
const JSON: &str = "HTTP/1.1 200 OK\nContent-Type: application/json";

#[tokio::test]
async fn a_search_plays_the_first_listed_station_that_answers() {
    let stations = serve(&[
        ("/live", reply(STREAM, b"").stalling()),
        ("/hls", reply(STREAM, b"").stalling()),
    ])
    .await;
    let entries = serde_json::json!([
        {"name": "HLS FM", "url_resolved": stations.url("/hls"), "hls": 1},
        {"name": "Gone FM", "url": "pls", "url_resolved": stations.url("/gone")},
        {"name": "Ftp FM", "url": "ftp://ftp.example/live", "url_resolved": "ftp://ftp.example/live"},
        {"name": "Listed FM", "url": stations.url("/live"), "homepage": "https://listed.example/", "url_resolved": stations.url("/stale")},
        {"name": "Later FM", "url_resolved": stations.url("/live")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let track = search(&api.url(""), "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(page(&track).as_deref(), Some("https://listed.example/"));
    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0].to_ascii_lowercase().contains("icy-metadata"),
        "{}",
        requests[0]
    );
    let targets: Vec<String> = stations
        .requests()
        .iter()
        .map(|request| request.split(' ').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(targets, ["/gone", "/live"]);
}

#[tokio::test]
async fn a_search_tries_at_most_three_stations() {
    let stations = serve(&[]).await;
    let entries: Vec<serde_json::Value> = (0..5)
        .map(|i| serde_json::json!({"name": format!("FM {i}"), "url_resolved": stations.url(&format!("/{i}"))}))
        .collect();
    let body = serde_json::to_vec(&entries).unwrap();
    let api = serve(&[(SEARCH, reply(JSON, &body))]).await;
    let err = search(&api.url(""), "test fm").await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "none of the radio stations found plays now"
    );
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Status(404)), "{last:?}");
    assert_eq!(stations.requests().len(), 3);
}

#[tokio::test]
async fn a_search_without_a_playable_station_finds_none() {
    for body in [
        "[]",
        r#"[{"name": "No FM"}]"#,
        r#"[{"url": ""}]"#,
        r#"[{"name": "Ftp FM", "url": "ftp://ftp.example/live"}]"#,
        r#"[{"name": null, "url": null, "url_resolved": null, "homepage": null, "hls": null}]"#,
    ] {
        let api = serve(&[(SEARCH, reply(JSON, body.as_bytes()))]).await;
        assert!(
            matches!(
                search(&api.url(""), "test fm").await,
                Err(RadioError::NoStation)
            ),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_search_that_fails_is_not_available() {
    let huge = format!("[{}]", " ".repeat(300 * 1024));
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    TEST_PORTS.lock().unwrap().push(port);
    let err = search(&format!("http://127.0.0.1:{port}"), "test fm")
        .await
        .unwrap_err();
    TEST_PORTS.lock().unwrap().retain(|&open| open != port);
    let RadioError::Search(cause) = err else {
        panic!("{err:?}");
    };
    assert!(
        matches!(
            cause.downcast_ref::<RadioError>(),
            Some(RadioError::Connect(_))
        ),
        "{cause:?}"
    );
    for answer in [
        reply("HTTP/1.1 503 Service Unavailable\nContent-Length: 0", b""),
        reply(JSON, b"<html>maintenance</html>"),
        reply(JSON, br#"{"name": "Not a list"}"#),
        reply(JSON, huge.as_bytes()),
    ] {
        let api = serve(&[(SEARCH, answer)]).await;
        let err = search(&api.url(""), "test fm").await.unwrap_err();
        assert!(matches!(err, RadioError::Search(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "the radio search is not available, try again later"
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let err = search(&format!("http://127.0.0.1:{port}"), "test fm")
        .await
        .unwrap_err();
    assert!(matches!(err, RadioError::Search(_)), "{err:?}");
}

#[tokio::test]
async fn a_listed_station_on_a_private_address_is_refused() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let body =
        format!(r#"[{{"name": "Home FM", "url_resolved": "http://127.0.0.1:{port}/live"}}]"#);
    let api = serve(&[(SEARCH, reply(JSON, body.as_bytes()))]).await;
    let err = search(&api.url(""), "test fm").await.unwrap_err();
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Private), "{last:?}");
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}

#[tokio::test]
async fn a_stream_not_heard_is_let_go_and_fetched_again_when_heard() {
    let body: Vec<u8> = (0..1500 * 1024).map(|i| (i % 251) as u8).collect();
    let server = serve(&[(
        "/live",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/mpeg", &body).trickling(),
    )])
    .await;
    let (mut reader, _) = opened(&server, "/live", &Stopper::new()).await;
    let started = Instant::now();
    while server.hung_up() < 2 {
        assert!(started.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(server.requests().len(), 2);
    let mut reader = tokio::task::spawn_blocking(move || {
        let mut first = [0u8; 1];
        reader.read_exact(&mut first).unwrap();
        reader
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(server.requests().len(), 2);
    let wanted = body.len() + 1;
    let data = tokio::task::spawn_blocking(move || {
        let mut data = vec![0u8; wanted];
        reader.read_exact(&mut data).map(|()| data)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(data[..3], body[1..4]);
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
#[ignore = "reaches Radio Browser and a real station over the network"]
async fn real_search_finds_a_station_by_its_name() {
    let track = search("https://all.api.radio-browser.info", "groove salad")
        .await
        .unwrap();
    assert!(
        track.title.starts_with("SomaFM Groove Salad"),
        "{}",
        track.title
    );
    assert_eq!(
        page(&track).as_deref(),
        Some("https://somafm.com/groovesalad/")
    );
}

#[tokio::test]
async fn a_stream_that_is_heard_is_kept() {
    let body: Vec<u8> = (0..1500 * 1024).map(|i| (i % 251) as u8).collect();
    let server = serve(&[(
        "/live",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/mpeg", &body).trickling_every(50),
    )])
    .await;
    let (mut reader, _) = opened(&server, "/live", &Stopper::new()).await;
    let reader = tokio::task::spawn_blocking(move || {
        let mut buf = vec![0u8; 1 << 20];
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(1500) {
            assert!(reader.read(&mut buf).unwrap() > 0);
            std::thread::sleep(Duration::from_millis(100));
        }
        reader
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.hung_up(), 1);
    assert_eq!(server.requests().len(), 2);
    drop(reader);
}

#[tokio::test]
async fn a_stream_that_cannot_be_fetched_again_fails_its_playback() {
    let body: Vec<u8> = (0..1500 * 1024).map(|i| (i % 251) as u8).collect();
    let server = serve(&[(
        "/live",
        reply("HTTP/1.1 200 OK\nContent-Type: audio/mpeg", &body).trickling(),
    )])
    .await;
    let (reader, _) = opened(&server, "/live", &Stopper::new()).await;
    let started = Instant::now();
    while server.hung_up() < 2 {
        assert!(started.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let requests = server.requests();
    assert!(
        requests
            .iter()
            .all(|request| request.to_ascii_lowercase().contains("icy-metadata: 1")),
        "{requests:?}"
    );
    drop(server);
    let (data, end) = read_all(reader).await;
    assert!(!data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::Private));
}

#[tokio::test]
async fn a_listed_playlist_is_named_after_its_listing() {
    let stations = serve(&[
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
    let entries = serde_json::json!([
        {"name": "Ftp FM", "url": "ftp://ftp.example/live", "url_resolved": stations.url("/live")},
        {"name": "Listed FM", "url": stations.url("/listen.pls"), "homepage": "https://listed.example/"},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    assert_eq!(
        search(&api.url(""), "test fm").await.unwrap().title,
        "Ftp FM"
    );
    let entries = serde_json::json!([
        {"name": "Ftp FM", "url": "ftp://ftp.example/live"},
        {"name": "Listed FM", "url": stations.url("/listen.pls"), "homepage": "https://listed.example/"},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let track = search(&api.url(""), "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(page(&track).as_deref(), Some("https://listed.example/"));
    let requests = stations.requests();
    assert!(
        requests
            .iter()
            .all(|request| request.to_ascii_lowercase().contains("icy-metadata: 1")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn a_search_tries_each_link_once_and_the_resolved_one_after_the_added_one() {
    let stations = serve(&[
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
    let entries = serde_json::json!([
        {"name": "Gone FM", "url": stations.url("/gone")},
        {"name": "Gone FM", "url": stations.url("/gone"), "url_resolved": stations.url("/gone")},
        {"name": "Page FM", "url": stations.url("/page"), "url_resolved": stations.url("/live")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    assert_eq!(
        search(&api.url(""), "test fm").await.unwrap().title,
        "Page FM"
    );
    let targets: Vec<String> = stations
        .requests()
        .iter()
        .map(|request| request.split(' ').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(targets, ["/gone", "/page", "/live"]);
}

#[tokio::test]
async fn a_search_of_only_hls_stations_says_so() {
    let body = r#"[{"name": "HLS FM", "url": "https://hls.example/live.m3u8", "hls": 1}]"#;
    let api = serve(&[(SEARCH, reply(JSON, body.as_bytes()))]).await;
    assert!(matches!(
        search(&api.url(""), "test fm").await,
        Err(RadioError::Hls)
    ));
}

#[tokio::test]
async fn silent_stations_each_get_their_turn() {
    let stations = serve(&[
        ("/a", Reply::silent()),
        ("/b", Reply::silent()),
        ("/c", Reply::silent()),
    ])
    .await;
    let entries = serde_json::json!([
        {"name": "A FM", "url": stations.url("/a")},
        {"name": "B FM", "url": stations.url("/b")},
        {"name": "C FM", "url": stations.url("/c")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let err = search(&api.url(""), "test fm").await.unwrap_err();
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Timeout), "{last:?}");
    assert_eq!(stations.requests().len(), 3);
}

#[tokio::test]
async fn a_slow_search_is_not_available() {
    let api = serve(&[(SEARCH, reply(JSON, b"[").trickling_every(100))]).await;
    let err = tokio::time::timeout(Duration::from_secs(5), search(&api.url(""), "test fm"))
        .await
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, RadioError::Search(_)), "{err:?}");
}

#[tokio::test]
async fn a_trickling_station_cannot_hold_a_search() {
    let stations = serve(&[
        (
            "/slow.pls",
            reply("HTTP/1.1 200 OK\nContent-Type: audio/x-scpls", b"").trickling_every(100),
        ),
        ("/live", reply(STREAM, b"").stalling()),
    ])
    .await;
    let entries = serde_json::json!([
        {"name": "Slow FM", "url": stations.url("/slow.pls")},
        {"name": "Live FM", "url": stations.url("/live")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let track = tokio::time::timeout(Duration::from_secs(5), search(&api.url(""), "test fm"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(track.title, "Live FM");
}
