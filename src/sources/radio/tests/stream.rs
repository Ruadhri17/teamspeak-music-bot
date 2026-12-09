use std::{
    io::Read,
    time::{Duration, Instant},
};

use reqwest::header::HeaderMap;
use url::Url;

use super::{
    Reply, STREAM, Server, found, metadata_stream, open_track, radio_failure, read_all, reply,
    serve, shown,
};
use crate::{
    process::Stopper,
    sources::radio::{
        NowPlaying, RadioError,
        station::{Delivery, station},
    },
};

async fn opened(server: &Server, path: &str, stop: &Stopper) -> (Box<dyn Read + Send>, NowPlaying) {
    open_track(&found(&server.url(path)).await.unwrap(), stop)
}

#[tokio::test]
async fn the_stream_plays_without_its_metadata() {
    let body = metadata_stream(b"StreamTitle='Artist - Title';");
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
async fn an_old_shoutcast_stream_plays_with_its_song() {
    let body = metadata_stream(b"StreamTitle='Artist - Title';");
    let server = serve(&[(
        "/;",
        reply(
            "ICY 200 OK\nicy-name: Old FM\nicy-metaint: 4\nContent-Type: audio/mpeg",
            &body,
        ),
    )])
    .await;
    let (reader, now) = opened(&server, "/;", &Stopper::new()).await;
    let (data, end) = read_all(reader).await;
    assert_eq!(data, b"abcdefghijkl");
    assert_eq!(now.get().as_deref(), Some("Artist - Title"));
    let err = end.unwrap_err();
    let err = err.get_ref().unwrap().downcast_ref::<RadioError>().unwrap();
    assert!(matches!(err, RadioError::Ended), "{err:?}");
}

#[tokio::test]
async fn an_old_shoutcast_head_in_pieces_plays() {
    let mut data = b"ICY 200 OK\nicy-name: Old FM\nicy-metaint: 4\n\n".to_vec();
    data.extend(metadata_stream(b"StreamTitle='Artist - Title';"));
    let server = serve(&[("/;", Reply::raw_in_pieces(&data, 43))]).await;
    let track = found(&server.url("/;")).await.unwrap();
    assert_eq!(track.title, "Old FM");
    let (reader, now) = open_track(&track, &Stopper::new());
    let (data, end) = read_all(reader).await;
    assert_eq!(data, b"abcdefghijkl");
    assert_eq!(now.get().as_deref(), Some("Artist - Title"));
    assert!(matches!(radio_failure(end), RadioError::Ended));
}

#[tokio::test]
async fn an_old_shoutcast_head_that_never_ends_times_out() {
    let server = serve(&[(
        "/;",
        Reply::raw_in_pieces(b"ICY 200 OK\nicy-name: Old FM", 0).trickling_every(100),
    )])
    .await;
    let track = station(
        Url::parse(&server.url("/;")).unwrap(),
        Delivery::Stream,
        &HeaderMap::new(),
        None,
    )
    .unwrap();
    let (reader, _) = open_track(&track, &Stopper::new());
    let (data, end) = tokio::time::timeout(Duration::from_secs(5), read_all(reader))
        .await
        .unwrap();
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::Timeout));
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
    crate::sources::radio::use_real_timeouts();
    let track = found("https://somafm.com/groovesalad.pls").await.unwrap();
    assert!(!track.title.is_empty());
    let (reader, now) = open_track(&track, &Stopper::new());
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
        ("/gone?token=secret", reply("HTTP/1.1 ABC OK", b"")),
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
            "sources::radio::tests::stream::a_radio_with_a_token_fails_into_the_log",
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
        Delivery::Stream,
        &HeaderMap::new(),
        None,
    )
    .unwrap();
    let (reader, _) = open_track(&track, &Stopper::new());
    let (data, end) = read_all(reader).await;
    assert!(data.is_empty());
    assert!(matches!(radio_failure(end), RadioError::NotStream));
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
