use std::{
    io,
    num::NonZeroUsize,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde_json::json;
use tracing::{
    Dispatch,
    subscriber::{DefaultGuard, NoSubscriber},
};

use url::Url;

use super::{BITRATE, Reply, STREAM, Server, TEST_PORTS, forget_port, page, reply, serve};

use crate::sources::{
    Location, QueryType, SearchKind, TrackRef,
    radio::{
        Candidate, RadioError, resolve,
        search::{Directories, choices_in, pick, search_in, stream_format},
        station::Delivery,
        use_real_timeouts,
    },
};

const TUNEIN_SEARCH: &str = "/profiles?query=test+fm&fullTextSearch=true";
const SEARCH: &str =
    "/json/stations/search?name=test+fm&limit=10&hidebroken=true&order=clickcount&reverse=true";
const JSON: &str = "HTTP/1.1 200 OK\nContent-Type: application/json";

async fn rb_search_at(base: &str, phrase: &str) -> Result<TrackRef, RadioError> {
    let directories = Directories {
        tunein_search: "http://127.0.0.1:1",
        tunein: "http://127.0.0.1:1",
        radio_browser: base,
    };
    search_in(&directories, phrase, BITRATE).await
}

async fn rb_search(api: &Server, phrase: &str) -> Result<TrackRef, RadioError> {
    rb_search_at(&api.url(""), phrase).await
}

async fn both(
    tunein: &Server,
    radio_browser: &Server,
    phrase: &str,
) -> Result<TrackRef, RadioError> {
    let directories = Directories {
        tunein_search: &tunein.url(""),
        tunein: &tunein.url(""),
        radio_browser: &radio_browser.url(""),
    };
    search_in(&directories, phrase, BITRATE).await
}

const HLS: &str = "HTTP/1.1 200 OK\nContent-Type: application/vnd.apple.mpegurl";

fn hls_playlist() -> Reply {
    reply(
        HLS,
        b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\n1.aac\n#EXTINF:6,\n2.aac\n",
    )
}

fn hls_file() -> Reply {
    reply("HTTP/1.1 200 OK\nContent-Type: audio/aac", b"audio")
}

fn opml(body: serde_json::Value) -> Reply {
    let answer = json!({"head": {"status": "200"}, "body": body});
    reply(JSON, answer.to_string().as_bytes())
}

fn tune(id: &str) -> String {
    format!("/Tune.ashx?id={id}&render=json")
}

fn describe(id: &str) -> String {
    format!("/Describe.ashx?id={id}&render=json")
}

fn station(title: &str, id: &str) -> serde_json::Value {
    json!({"GuideId": id, "Type": "Station", "Title": title})
}

fn tunein_found(entries: serde_json::Value) -> Reply {
    let answer = json!({"Items": [{"ContainerType": "Stations", "Children": entries}]});
    reply(JSON, answer.to_string().as_bytes())
}

fn targets(server: &Server) -> Vec<String> {
    server
        .requests()
        .iter()
        .map(|request| request.split(' ').nth(1).unwrap().to_owned())
        .collect()
}

fn asked_about(tunein: &Server, id: &str) -> bool {
    let asked = targets(tunein);
    asked.contains(&tune(id)) || asked.contains(&describe(id))
}

async fn radio_browser_with(name: &str, link: &str) -> Server {
    let body = json!([{"name": name, "url": link, "homepage": "https://listed.example/"}]);
    serve(&[(SEARCH, reply(JSON, body.to_string().as_bytes()))]).await
}

#[tokio::test]
async fn a_search_plays_the_first_listed_station_that_answers() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let entries = json!([
        {"name": "Gone FM", "url": "pls", "url_resolved": stations.url("/gone")},
        {"name": "Ftp FM", "url": "ftp://ftp.example/live", "url_resolved": "ftp://ftp.example/live"},
        {"name": "Listed FM", "url": stations.url("/live"), "homepage": "https://listed.example/", "favicon": "https://listed.example/logo.png", "url_resolved": stations.url("/stale")},
        {"name": "Later FM", "url_resolved": stations.url("/live")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let track = rb_search(&api, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(page(&track).as_deref(), Some("https://listed.example/"));
    assert_eq!(
        track.picture.as_ref().map(Url::as_str),
        Some("https://listed.example/logo.png")
    );
    let requests = api.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        !requests[0].to_ascii_lowercase().contains("icy-metadata"),
        "{}",
        requests[0]
    );
    assert_eq!(targets(&stations), ["/gone", "/live"]);
}

#[tokio::test]
async fn a_search_tries_at_most_three_stations() {
    let stations = serve(&[]).await;
    let entries: Vec<serde_json::Value> = (0..5)
        .map(|i| json!({"name": format!("FM {i}"), "url_resolved": stations.url(&format!("/{i}"))}))
        .collect();
    let body = serde_json::to_vec(&entries).unwrap();
    let api = serve(&[(SEARCH, reply(JSON, &body))]).await;
    let err = rb_search(&api, "test fm").await.unwrap_err();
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
            matches!(rb_search(&api, "test fm").await, Err(RadioError::NoStation)),
            "{body}"
        );
    }
}

#[tokio::test]
async fn a_radio_browser_server_error_is_asked_once_more() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let body = json!([{"name": "Listed FM", "url": stations.url("/live")}]);
    let unavailable = || reply("HTTP/1.1 503 Service Unavailable\nContent-Length: 0", b"");
    let api = serve(&[
        (SEARCH, unavailable()),
        (SEARCH, reply(JSON, body.to_string().as_bytes())),
    ])
    .await;
    let track = rb_search(&api, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(api.requests().len(), 2);
    let api = serve(&[(SEARCH, unavailable()), (SEARCH, unavailable())]).await;
    assert!(matches!(
        rb_search(&api, "test fm").await,
        Err(RadioError::Search(_))
    ));
    assert_eq!(api.requests().len(), 2);
    let api = serve(&[(
        SEARCH,
        reply("HTTP/1.1 404 Not Found\nContent-Length: 0", b""),
    )])
    .await;
    assert!(rb_search(&api, "test fm").await.is_err());
    assert_eq!(api.requests().len(), 1);
}

#[tokio::test]
async fn a_search_that_fails_is_not_available() {
    let huge = format!("[{}]", " ".repeat(300 * 1024));
    let closed = tokio::net::TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let port = closed.local_addr().unwrap().port();
    TEST_PORTS.lock().unwrap().push(port);
    let err = rb_search_at(&format!("http://127.0.0.1:{port}"), "test fm")
        .await
        .unwrap_err();
    forget_port(port);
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
        let err = rb_search(&api, "test fm").await.unwrap_err();
        assert!(matches!(err, RadioError::Search(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            "the radio search is not available, try again later"
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let err = rb_search_at(&format!("http://127.0.0.1:{port}"), "test fm")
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
    let err = rb_search(&api, "test fm").await.unwrap_err();
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Private), "{last:?}");
    let accepted = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}

#[tokio::test]
#[ignore = "reaches Radio Browser and a real station over the network"]
async fn real_search_finds_a_station_by_its_name() {
    use_real_timeouts();
    let directories = Directories {
        tunein_search: "http://127.0.0.1:1",
        tunein: "http://127.0.0.1:1",
        radio_browser: "https://all.api.radio-browser.info",
    };
    let track = search_in(&directories, "groove salad", BITRATE)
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
    let entries = json!([
        {"name": "Ftp FM", "url": "ftp://ftp.example/live", "url_resolved": stations.url("/live")},
        {"name": "Listed FM", "url": stations.url("/listen.pls"), "homepage": "https://listed.example/"},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    assert_eq!(rb_search(&api, "test fm").await.unwrap().title, "Ftp FM");
    let entries = json!([
        {"name": "Ftp FM", "url": "ftp://ftp.example/live"},
        {"name": "Listed FM", "url": stations.url("/listen.pls"), "homepage": "https://listed.example/"},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let track = rb_search(&api, "test fm").await.unwrap();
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
    let entries = json!([
        {"name": "Gone FM", "url": stations.url("/gone")},
        {"name": "Gone FM", "url": stations.url("/gone"), "url_resolved": stations.url("/gone")},
        {"name": "Page FM", "url": stations.url("/page"), "url_resolved": stations.url("/live")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    assert_eq!(rb_search(&api, "test fm").await.unwrap().title, "Page FM");
    assert_eq!(targets(&stations), ["/gone", "/page", "/live"]);
}

#[tokio::test]
async fn a_search_plays_an_hls_station() {
    let stations = serve(&[("/live.m3u8", hls_playlist()), ("/1.aac", hls_file())]).await;
    let body = json!([{"name": "HLS FM", "url": stations.url("/live.m3u8"), "hls": 1}]);
    let api = serve(&[(SEARCH, reply(JSON, body.to_string().as_bytes()))]).await;
    let track = rb_search(&api, "test fm").await.unwrap();
    assert_eq!(track.title, "HLS FM");
    let Location::Radio(station) = &track.location else {
        panic!("{track:?}");
    };
    assert_eq!(station.delivery, Delivery::Hls);
}

#[tokio::test]
async fn silent_stations_each_get_their_turn() {
    let stations = serve(&[
        ("/a", Reply::silent()),
        ("/b", Reply::silent()),
        ("/c", Reply::silent()),
    ])
    .await;
    let entries = json!([
        {"name": "A FM", "url": stations.url("/a")},
        {"name": "B FM", "url": stations.url("/b")},
        {"name": "C FM", "url": stations.url("/c")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let err = rb_search(&api, "test fm").await.unwrap_err();
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Timeout), "{last:?}");
    assert_eq!(stations.requests().len(), 3);
}

#[tokio::test]
async fn a_slow_search_is_not_available() {
    let api = serve(&[(SEARCH, reply(JSON, b"[").trickling_every(100))]).await;
    let err = tokio::time::timeout(Duration::from_secs(5), rb_search(&api, "test fm"))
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
    let entries = json!([
        {"name": "Slow FM", "url": stations.url("/slow.pls")},
        {"name": "Live FM", "url": stations.url("/live")},
    ]);
    let api = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let track = tokio::time::timeout(Duration::from_secs(5), rb_search(&api, "test fm"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(track.title, "Live FM");
}

#[tokio::test]
async fn tunein_comes_first_with_its_name_and_homepage() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            reply(
                JSON,
                json!({"Items": [
                    {"ContainerType": "Programs", "Children": [{"GuideId": "p1", "Title": "Test FM Show"}]},
                    {"ContainerType": "Stations", "Children": [
                        station("Other Radio", "s9"),
                        station("Test Radio", "s8"),
                        station("The Test FM", "s1"),
                    ]},
                    {"ContainerType": "Artists", "Children": [{"GuideId": "m1", "Title": "Test FM"}]},
                ]})
                .to_string()
                .as_bytes(),
            ),
        ),
        (
            &tune("s1"),
            opml(json!([{"url": stations.url("/live"), "media_type": "mp3"}])),
        ),
        (
            &describe("s1"),
            opml(json!([{"url": "https://tunein-listed.example/", "logo": "https://cdn-profiles.tunein.example/s1/logoq.png"}])),
        ),
    ])
    .await;
    let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "The Test FM");
    assert_eq!(
        track.picture.as_ref().map(Url::as_str),
        Some("https://cdn-profiles.tunein.example/s1/logoq.png")
    );
    assert_eq!(
        page(&track).as_deref(),
        Some("https://tunein-listed.example/")
    );
    assert!(radio_browser.requests().is_empty());
    for id in ["s9", "s8", "p1", "m1"] {
        assert!(!asked_about(&tunein, id), "{id}");
    }
    assert!(matches!(track.location, Location::Radio(_)));
}

#[tokio::test]
async fn tunein_hls_links_play() {
    let stations = serve(&[
        ("/live.m3u8", hls_playlist()),
        ("/1.aac", hls_file()),
        ("/live", reply(STREAM, b"").stalling()),
    ])
    .await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (
            &tune("s1"),
            opml(json!([
                {"url": "ftp://ftp.example/live"},
                {"url": stations.url("/live.m3u8"), "media_type": "hls", "is_hls_advanced": "true"},
                {"url": stations.url("/live")},
            ])),
        ),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    assert_eq!(
        both(&tunein, &radio_browser, "test fm")
            .await
            .unwrap()
            .title,
        "Test FM"
    );
    assert_eq!(targets(&stations), ["/live.m3u8", "/1.aac"]);
}

#[tokio::test]
async fn without_a_tunein_station_that_plays_radio_browser_plays() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    for answer in [
        opml(json!([
            station("Other Radio", "s9"),
            station("Test Radio", "s8")
        ])),
        opml(json!([])),
        reply("HTTP/1.1 500 Internal Server Error\nContent-Length: 0", b""),
        reply("HTTP/1.1 400 Bad Request\nContent-Length: 0", b""),
        reply(JSON, br#"{"Items": null}"#),
        reply(JSON, b"<html/>"),
    ] {
        let tunein = serve(&[(TUNEIN_SEARCH, answer)]).await;
        let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
        let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
        assert_eq!(track.title, "Listed FM");
        assert_eq!(page(&track).as_deref(), Some("https://listed.example/"));
    }
}

#[tokio::test]
async fn a_tunein_fault_is_no_station() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let fault = json!({"head": {"status": "400", "fault": "Invalid"}, "body": [{"url": stations.url("/live")}]});
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (&tune("s1"), reply(JSON, fault.to_string().as_bytes())),
    ])
    .await;
    let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
    assert_eq!(
        both(&tunein, &radio_browser, "test fm")
            .await
            .unwrap()
            .title,
        "Listed FM"
    );
}

#[tokio::test]
async fn a_tunein_station_that_does_not_play_leaves_radio_browser_its_tries() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let dead: Vec<serde_json::Value> = (0..5)
        .map(|i| json!({"url": stations.url(&format!("/dead{i}"))}))
        .collect();
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (&tune("s1"), opml(json!(dead))),
    ])
    .await;
    let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(targets(&stations), ["/dead0", "/dead1", "/dead2", "/live"]);
}

#[tokio::test]
async fn tunein_asks_for_no_station_after_its_tries() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let dead: Vec<serde_json::Value> = (0..3)
        .map(|i| json!({"url": stations.url(&format!("/dead{i}"))}))
        .collect();
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([
                station("Test FM", "s1"),
                station("Test FM Two", "s2")
            ])),
        ),
        (&tune("s1"), opml(json!(dead))),
        (&tune("s2"), opml(json!([{"url": stations.url("/live")}]))),
    ])
    .await;
    let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert!(!asked_about(&tunein, "s2"));
}

#[tokio::test]
async fn a_tunein_station_without_a_description_keeps_its_own_page() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM Listed", "s1")])),
        ),
        (&tune("s1"), opml(json!([{"url": stations.url("/live")}]))),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM Listed");
    assert_eq!(page(&track).as_deref(), Some("https://test.example/"));
}

#[tokio::test]
async fn a_whole_search_ends_in_time() {
    let paths: Vec<String> = (0..6).map(|i| format!("/silent{i}")).collect();
    let routes: Vec<(&str, Reply)> = paths
        .iter()
        .map(|path| (path.as_str(), Reply::silent()))
        .collect();
    let stations = serve(&routes).await;
    let silent: Vec<serde_json::Value> = (0..3)
        .map(|i| json!({"url": stations.url(&format!("/silent{i}"))}))
        .collect();
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (&tune("s1"), opml(json!(silent))),
    ])
    .await;
    let listings: Vec<serde_json::Value> = (3..6)
        .map(|i| json!({"name": "Listed FM", "url": stations.url(&format!("/silent{i}"))}))
        .collect();
    let radio_browser =
        serve(&[(SEARCH, reply(JSON, json!(listings).to_string().as_bytes()))]).await;
    let started = Instant::now();
    let err = both(&tunein, &radio_browser, "test fm").await.unwrap_err();
    assert!(
        started.elapsed() < Duration::from_millis(5800),
        "{:?}",
        started.elapsed()
    );
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Timeout), "{last:?}");
}

#[tokio::test]
#[ignore = "reaches TuneIn and a real station over the network"]
async fn real_tunein_finds_a_station_by_its_name() {
    use_real_timeouts();
    let directories = Directories {
        tunein_search: "https://api.tunein.com",
        tunein: "https://opml.radiotime.com",
        radio_browser: "http://127.0.0.1:1",
    };
    let track = search_in(&directories, "jazz24", BITRATE).await.unwrap();
    assert!(track.title.contains("Jazz24"), "{}", track.title);
}

#[tokio::test]
async fn a_capitalised_phrase_finds_a_tunein_station() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            "/profiles?query=Test+FM&fullTextSearch=true",
            tunein_found(json!([station("The Test FM", "s1")])),
        ),
        (&tune("s1"), opml(json!([{"url": stations.url("/live")}]))),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "Test FM").await.unwrap();
    assert_eq!(track.title, "The Test FM");
    assert!(radio_browser.requests().is_empty());
}

#[tokio::test]
async fn a_tunein_station_with_the_words_apart_plays() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("FM Hits Test", "s1")])),
        ),
        (&tune("s1"), opml(json!([{"url": stations.url("/live")}]))),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "FM Hits Test");
}

#[tokio::test]
async fn a_later_tunein_station_plays_when_earlier_ones_do_not() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([
                station("Test FM One", "s1"),
                station("Test FM Two", "s2"),
                station("Test FM Three", "s3")
            ])),
        ),
        (&tune("s2"), opml(json!([{"url": stations.url("/dead")}]))),
        (&tune("s3"), opml(json!([{"url": stations.url("/live")}]))),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM Three");
    assert_eq!(targets(&stations), ["/dead", "/live"]);
    assert!(radio_browser.requests().is_empty());
}

#[tokio::test]
async fn only_tunein_stations_are_asked_for_their_links() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let live = opml(json!([{"url": stations.url("/live")}]));
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([
                {"GuideId": "p7", "Title": "Test FM Show"},
                {"GuideId": "t7", "Title": "Test FM Topic"},
                {"GuideId": "m7", "Title": "Test FM Artist"},
                station("Test FM Odd", "s7x"),
                station("Test FM Bare", "s"),
                station("Test FM", "s1")
            ])),
        ),
        (&tune("p7"), live.clone()),
        (&tune("m7"), live.clone()),
        (&tune("t7"), live.clone()),
        (&tune("s7x"), live.clone()),
        (&tune("s"), live.clone()),
        (&tune("s1"), live),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM");
    for id in ["p7", "t7", "m7", "s7x", "s"] {
        assert!(!asked_about(&tunein, id), "{id}");
    }
}

#[tokio::test]
async fn tunein_links_that_cannot_play_take_no_try() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (
            &tune("s1"),
            opml(json!([
                {"url": "ftp://ftp.example/a"},
                {"url": "ftp://ftp.example/b"},
                {"url": "ftp://ftp.example/c"},
                {"url": "http://cdn-cms.tunein.com/service/Audio/notcompatible.enUS.mp3"},
                {"url": "http://cdn-cms.tunein.com/service/Audio/notcompatible.enUS.mp3?a"},
                {"url": "http://cdn-cms.tunein.com/service/Audio/notcompatible.enUS.mp3?b"},
                {"url": stations.url("/live"), "is_hls_advanced": null, "media_type": null},
            ])),
        ),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM");
    assert_eq!(targets(&stations), ["/live"]);
}

#[tokio::test]
async fn tunein_entries_with_nulls_are_left_out() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            reply(
                JSON,
                json!({"Items": [
                    {"ContainerType": null, "Children": null},
                    {"Children": [{"GuideId": null, "Title": null}, station("Test FM", "s1")]},
                ]})
                .to_string()
                .as_bytes(),
            ),
        ),
        (
            &tune("s1"),
            opml(json!([{"url": null}, {"url": stations.url("/live")}])),
        ),
        (&describe("s1"), opml(json!([{"url": null}]))),
    ])
    .await;
    let radio_browser = serve(&[]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM");
    assert_eq!(page(&track).as_deref(), Some("https://test.example/"));
}

#[tokio::test]
async fn a_trickling_tunein_leaves_radio_browser_its_turn() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[(TUNEIN_SEARCH, reply(JSON, b"{").trickling_every(100))]).await;
    let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
    let started = Instant::now();
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert!(
        started.elapsed() < Duration::from_millis(2500),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn tunein_takes_at_most_half_of_a_search() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let ids: Vec<String> = (1..=5).map(|i| format!("s{i}")).collect();
    let found: Vec<serde_json::Value> = ids.iter().map(|id| station("Test FM", id)).collect();
    let tunes: Vec<String> = ids.iter().map(|id| tune(id)).collect();
    let mut routes = vec![(TUNEIN_SEARCH, tunein_found(json!(found)))];
    routes.extend(tunes.iter().map(|path| (path.as_str(), Reply::silent())));
    let tunein = serve(&routes).await;
    let radio_browser = radio_browser_with("Listed FM", &stations.url("/live")).await;
    let started = Instant::now();
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert!(
        started.elapsed() < Duration::from_millis(4000),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn tunein_is_asked_about_five_stations_at_most() {
    let ids: Vec<String> = (1..=7).map(|i| format!("s{i}")).collect();
    let found: Vec<serde_json::Value> = ids.iter().map(|id| station("Test FM", id)).collect();
    let tunes: Vec<String> = ids.iter().map(|id| tune(id)).collect();
    let mut routes = vec![(TUNEIN_SEARCH, tunein_found(json!(found)))];
    routes.extend(tunes.iter().map(|path| (path.as_str(), opml(json!([])))));
    let tunein = serve(&routes).await;
    let radio_browser = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let err = both(&tunein, &radio_browser, "test fm").await.unwrap_err();
    assert!(matches!(err, RadioError::NoStation), "{err:?}");
    let asked: Vec<&str> = ids
        .iter()
        .filter(|id| asked_about(&tunein, id))
        .map(String::as_str)
        .collect();
    assert_eq!(asked, ["s1", "s2", "s3", "s4", "s5"]);
}

#[tokio::test]
async fn slow_tunein_descriptions_do_not_hold_its_stations() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let ids: Vec<String> = (1..=4).map(|i| format!("s{i}")).collect();
    let found: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| station(&format!("Test FM {id}"), id))
        .collect();
    let tunes: Vec<String> = ids.iter().map(|id| tune(id)).collect();
    let descriptions: Vec<String> = ids[..3].iter().map(|id| describe(id)).collect();
    let mut routes = vec![(TUNEIN_SEARCH, tunein_found(json!(found)))];
    for path in &tunes[..3] {
        routes.push((path.as_str(), opml(json!([]))));
    }
    routes.push((
        tunes[3].as_str(),
        opml(json!([{"url": stations.url("/live")}])),
    ));
    routes.extend(
        descriptions
            .iter()
            .map(|path| (path.as_str(), Reply::silent())),
    );
    let tunein = serve(&routes).await;
    let radio_browser = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM s4");
    assert_eq!(page(&track).as_deref(), Some("https://test.example/"));
}

#[tokio::test]
async fn a_link_tunein_tried_counts_in_radio_browser() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (&tune("s1"), opml(json!([{"url": stations.url("/dead")}]))),
    ])
    .await;
    let empty = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let err = both(&tunein, &empty, "test fm").await.unwrap_err();
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Status(404)), "{last:?}");
    let listed = json!([
        {"name": "Dead FM", "url": stations.url("/dead")},
        {"name": "Listed FM", "url": stations.url("/live")},
    ]);
    let radio_browser = serve(&[(SEARCH, reply(JSON, listed.to_string().as_bytes()))]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Listed FM");
    assert_eq!(targets(&stations), ["/dead", "/dead", "/live"]);
}

#[tokio::test]
async fn a_tunein_station_of_an_hls_kind_the_bot_cannot_play_says_why() {
    let stations = serve(&[(
        "/live.m3u8",
        reply(
            HLS,
            b"#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:6,\n1.m4s\n",
        ),
    )])
    .await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (
            &tune("s1"),
            opml(json!([{"url": stations.url("/live.m3u8"), "media_type": "hls"}])),
        ),
    ])
    .await;
    for answer in [
        reply(JSON, b"[]"),
        reply("HTTP/1.1 503 Service Unavailable\nContent-Length: 0", b""),
    ] {
        let radio_browser = serve(&[(SEARCH, answer)]).await;
        let err = both(&tunein, &radio_browser, "test fm").await.unwrap_err();
        let RadioError::NotPlaying(last) = err else {
            panic!("{err:?}");
        };
        assert!(matches!(*last, RadioError::Hls), "{last:?}");
    }
}

#[tokio::test]
async fn tunein_stations_that_do_not_play_are_told_when_radio_browser_is_down() {
    let stations = serve(&[]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (&tune("s1"), opml(json!([{"url": stations.url("/dead")}]))),
    ])
    .await;
    let radio_browser = serve(&[(
        SEARCH,
        reply("HTTP/1.1 503 Service Unavailable\nContent-Length: 0", b""),
    )])
    .await;
    let err = both(&tunein, &radio_browser, "test fm").await.unwrap_err();
    let RadioError::NotPlaying(last) = err else {
        panic!("{err:?}");
    };
    assert!(matches!(*last, RadioError::Status(404)), "{last:?}");
}

#[tokio::test]
async fn without_a_station_from_tunein_radio_browser_down_is_not_available() {
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([station("Test FM", "s1")])),
        ),
        (&tune("s1"), opml(json!([]))),
    ])
    .await;
    let radio_browser = serve(&[(
        SEARCH,
        reply("HTTP/1.1 503 Service Unavailable\nContent-Length: 0", b""),
    )])
    .await;
    let err = both(&tunein, &radio_browser, "test fm").await.unwrap_err();
    assert!(matches!(err, RadioError::Search(_)), "{err:?}");
}

#[tokio::test]
async fn tunein_names_are_compared_without_accents_spaces_or_punctuation() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    for (phrase, query, name) in [
        ("antyradio", "antyradio", "Anty Radio"),
        ("radio-zet", "radio-zet", "Radio ZET"),
        ("trojka", "trojka", "Polskie Radio Tr\u{f3}jka"),
        ("lodz", "lodz", "Radio \u{141}\u{f3}d\u{17a}"),
        ("Z\u{fc}rich", "Z%C3%BCrich", "Radio Zurich"),
        ("bbc radio1", "bbc+radio1", "BBC Radio 1"),
    ] {
        let path = format!("/profiles?query={query}&fullTextSearch=true");
        let tunein = serve(&[
            (
                path.as_str(),
                tunein_found(json!([station("Other FM", "s2"), station(name, "s1")])),
            ),
            (&tune("s1"), opml(json!([{"url": stations.url("/live")}]))),
        ])
        .await;
        let radio_browser = serve(&[]).await;
        let track = both(&tunein, &radio_browser, phrase).await.unwrap();
        assert_eq!(track.title, name, "{phrase}");
        assert!(!asked_about(&tunein, "s2"), "{phrase}");
    }
}

#[tokio::test]
async fn a_slow_tunein_station_leaves_the_next_its_turn() {
    let stations = serve(&[("/live", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([
                station("Test FM One", "s1"),
                station("Test FM Two", "s2")
            ])),
        ),
        (&tune("s1"), reply(JSON, b"{").trickling_every(100)),
        (&tune("s2"), opml(json!([{"url": stations.url("/live")}]))),
    ])
    .await;
    let radio_browser = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let track = both(&tunein, &radio_browser, "test fm").await.unwrap();
    assert_eq!(track.title, "Test FM Two");
}

#[tokio::test]
async fn a_radio_search_finds_no_albums_or_playlists() {
    let query = QueryType::Phrase("jazz".to_owned());
    for kind in [SearchKind::Album, SearchKind::Playlist] {
        assert!(matches!(
            resolve(&query, kind, BITRATE).await,
            Err(RadioError::NoAlbums)
        ));
    }
}

const FIVE: NonZeroUsize = NonZeroUsize::new(5).unwrap();

async fn listed(
    tunein: &Server,
    radio_browser: &Server,
    count: NonZeroUsize,
) -> Result<Vec<(Candidate, Option<String>)>, RadioError> {
    let directories = Directories {
        tunein_search: &tunein.url(""),
        tunein: &tunein.url(""),
        radio_browser: &radio_browser.url(""),
    };
    choices_in(&directories, "test fm", count).await
}

fn names(listed: &[(Candidate, Option<String>)]) -> Vec<(&str, Option<&str>)> {
    listed
        .iter()
        .map(|(station, format)| (station.name(), format.as_deref()))
        .collect()
}

async fn tunein_with_two_stations(stations: &Server) -> Server {
    serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([
                station("Test FM One", "s1"),
                station("Other Radio", "s9"),
                station("Test FM Ftp", "s2"),
                station("Test FM Two", "s3"),
            ])),
        ),
        (
            &tune("s1"),
            opml(json!([
                {"url": stations.url("/one"), "media_type": "mp3", "bitrate": 128},
                {"url": stations.url("/one-low"), "media_type": "mp3", "bitrate": "32"},
            ])),
        ),
        (
            &describe("s1"),
            opml(json!([{"url": "https://one.example/", "logo": "https://one.example/logo.png"}])),
        ),
        (
            &tune("s2"),
            opml(json!([{"url": "ftp://ftp.example/live"}])),
        ),
        (
            &tune("s3"),
            opml(json!([{"url": stations.url("/three"), "media_type": "aac"}])),
        ),
    ])
    .await
}

#[tokio::test]
async fn a_list_has_tunein_first_then_radio_browser_without_trying_a_link() {
    let stations = serve(&[]).await;
    let tunein = tunein_with_two_stations(&stations).await;
    let entries = json!([
        {"name": "Same FM", "url": stations.url("/one"), "codec": "MP3", "bitrate": 128},
        {"name": "Browser FM", "url": stations.url("/four"), "codec": "AAC+", "bitrate": 64},
        {"name": "Plain FM", "url_resolved": stations.url("/five"), "codec": 5, "bitrate": -1},
        {"name": "Odd FM", "url": stations.url("/six"), "codec": "[b]x[/b]", "bitrate": "96"},
    ]);
    let radio_browser = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let found = listed(&tunein, &radio_browser, FIVE).await.unwrap();
    assert_eq!(
        names(&found),
        [
            ("Test FM One", Some("MP3 128 kbit/s")),
            ("Test FM Two", Some("AAC")),
            ("Browser FM", Some("AAC+ 64 kbit/s")),
            ("Plain FM", None),
            ("Odd FM", Some("96 kbit/s")),
        ]
    );
    assert!(stations.requests().is_empty());
    assert!(!asked_about(&tunein, "s9"));
}

#[tokio::test]
async fn a_list_asks_radio_browser_only_for_what_tunein_lacks() {
    let stations = serve(&[]).await;
    let tunein = tunein_with_two_stations(&stations).await;
    let radio_browser = serve(&[]).await;
    let two = NonZeroUsize::new(2).unwrap();
    let found = listed(&tunein, &radio_browser, two).await.unwrap();
    assert_eq!(found.len(), 2);
    assert!(radio_browser.requests().is_empty());
}

#[tokio::test]
async fn a_list_tells_why_it_is_empty() {
    let empty = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let nothing = serve(&[(TUNEIN_SEARCH, tunein_found(json!([])))]).await;
    assert!(matches!(
        listed(&nothing, &empty, FIVE).await,
        Err(RadioError::NoStation)
    ));
    let broken = serve(&[]).await;
    assert!(matches!(
        listed(&broken, &broken, FIVE).await,
        Err(RadioError::Search(_))
    ));
}

#[tokio::test]
async fn a_pick_plays_the_first_link_that_answers_with_the_listed_name() {
    let stations = serve(&[("/one-low", reply(STREAM, b"").stalling())]).await;
    let tunein = tunein_with_two_stations(&stations).await;
    let radio_browser = serve(&[]).await;
    let found = listed(&tunein, &radio_browser, NonZeroUsize::MIN)
        .await
        .unwrap();
    let track = pick(&found[0].0, BITRATE).await.unwrap();
    assert_eq!(track.title, "Test FM One");
    assert_eq!(page(&track).as_deref(), Some("https://one.example/"));
    assert_eq!(
        track.picture.as_ref().map(Url::as_str),
        Some("https://one.example/logo.png")
    );
    assert_eq!(targets(&stations), ["/one", "/one-low"]);
}

#[tokio::test]
async fn a_pick_from_radio_browser_has_the_logo_it_lists() {
    let stations = serve(&[("/four", reply(STREAM, b"").stalling())]).await;
    let tunein = serve(&[(TUNEIN_SEARCH, tunein_found(json!([])))]).await;
    let entries = json!([
        {"name": "Browser FM", "url": stations.url("/four"), "favicon": "https://browser.example/logo.png"},
    ]);
    let radio_browser = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let found = listed(&tunein, &radio_browser, NonZeroUsize::MIN)
        .await
        .unwrap();
    let track = pick(&found[0].0, BITRATE).await.unwrap();
    assert_eq!(
        track.picture.as_ref().map(Url::as_str),
        Some("https://browser.example/logo.png")
    );
}

#[tokio::test]
async fn a_pick_that_does_not_play_tells_why() {
    let stations = serve(&[]).await;
    let tunein = tunein_with_two_stations(&stations).await;
    let radio_browser = serve(&[]).await;
    let found = listed(&tunein, &radio_browser, NonZeroUsize::MIN)
        .await
        .unwrap();
    let Err(RadioError::PickedNotPlaying(last)) = pick(&found[0].0, BITRATE).await else {
        panic!("the pick played");
    };
    assert!(matches!(*last, RadioError::Status(404)));
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn capture() -> (Self, DefaultGuard) {
        static NOT_THE_ONLY_DISPATCH: OnceLock<Dispatch> = OnceLock::new();
        NOT_THE_ONLY_DISPATCH.get_or_init(|| Dispatch::new(NoSubscriber::default()));
        let logs = Self::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[tokio::test]
async fn a_list_warns_when_tunein_describes_no_station() {
    let (logs, _guard) = Logs::capture();
    let tunein = serve(&[(
        TUNEIN_SEARCH,
        tunein_found(json!([station("Test FM One", "s1")])),
    )])
    .await;
    let empty = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    assert!(matches!(
        listed(&tunein, &empty, FIVE).await,
        Err(RadioError::NoStation)
    ));
    assert!(
        logs.text().contains("the TuneIn search failed"),
        "{}",
        logs.text()
    );
}

#[test]
fn a_format_shows_only_what_is_known_and_safe() {
    assert_eq!(stream_format("mp3", 128).as_deref(), Some("MP3 128 kbit/s"));
    assert_eq!(stream_format(" aac+ ", 0).as_deref(), Some("AAC+"));
    assert_eq!(stream_format("", 64).as_deref(), Some("64 kbit/s"));
    assert_eq!(stream_format("", 0), None);
    assert_eq!(stream_format("[url=x]y", 0), None);
    assert_eq!(
        stream_format("averylongcodecname", 96).as_deref(),
        Some("96 kbit/s")
    );
}

#[tokio::test]
async fn a_list_keeps_tunein_when_radio_browser_fails() {
    let stations = serve(&[]).await;
    let tunein = tunein_with_two_stations(&stations).await;
    let radio_browser = serve(&[]).await;
    let found = listed(&tunein, &radio_browser, FIVE).await.unwrap();
    assert_eq!(
        names(&found),
        [
            ("Test FM One", Some("MP3 128 kbit/s")),
            ("Test FM Two", Some("AAC"))
        ]
    );
}

#[tokio::test]
async fn a_station_tunein_gives_no_links_of_leaves_the_others() {
    let stations = serve(&[]).await;
    let tunein = serve(&[
        (
            TUNEIN_SEARCH,
            tunein_found(json!([
                station("Test FM Gone", "s4"),
                station("Test FM One", "s1"),
            ])),
        ),
        (
            &tune("s1"),
            opml(json!([{"url": stations.url("/one"), "media_type": "mp3", "bitrate": 128}])),
        ),
    ])
    .await;
    let empty = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let found = listed(&tunein, &empty, FIVE).await.unwrap();
    assert_eq!(names(&found), [("Test FM One", Some("MP3 128 kbit/s"))]);
}

#[tokio::test]
async fn a_long_list_describes_every_station_with_its_own_links() {
    let stations = serve(&[]).await;
    let numbers = 1..=7_u32;
    let found = json!(
        numbers
            .clone()
            .map(|n| station(&format!("Test FM {n}"), &format!("s{n}")))
            .collect::<Vec<_>>()
    );
    let tunes: Vec<String> = numbers.clone().map(|n| tune(&format!("s{n}"))).collect();
    let mut routes = vec![(TUNEIN_SEARCH, tunein_found(found))];
    for (n, path) in numbers.clone().zip(&tunes) {
        let link = stations.url(&format!("/{n}"));
        routes.push((
            path.as_str(),
            opml(json!([{"url": link, "media_type": "mp3", "bitrate": n * 10}])),
        ));
    }
    let tunein = serve(&routes).await;
    let empty = serve(&[(SEARCH, reply(JSON, b"[]"))]).await;
    let ten = NonZeroUsize::new(10).unwrap();
    let found = listed(&tunein, &empty, ten).await.unwrap();
    let expected: Vec<(String, Option<String>)> = numbers
        .map(|n| (format!("Test FM {n}"), Some(format!("MP3 {n}0 kbit/s"))))
        .collect();
    let listed: Vec<(String, Option<String>)> = names(&found)
        .into_iter()
        .map(|(name, format)| (name.to_owned(), format.map(str::to_owned)))
        .collect();
    assert_eq!(listed, expected);
}

#[tokio::test]
async fn a_list_takes_hls_stations() {
    let stations = serve(&[]).await;
    let nothing = serve(&[(TUNEIN_SEARCH, tunein_found(json!([])))]).await;
    let entries =
        json!([{"name": "HLS FM", "url": stations.url("/hls.m3u8"), "hls": 1, "codec": "AAC"}]);
    let radio_browser = serve(&[(SEARCH, reply(JSON, entries.to_string().as_bytes()))]).await;
    let found = listed(&nothing, &radio_browser, FIVE).await.unwrap();
    assert_eq!(names(&found), [("HLS FM", Some("AAC"))]);
    assert!(stations.requests().is_empty());
}
