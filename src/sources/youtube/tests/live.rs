use url::Url;

use super::{LIMIT, config, parse_output, printing, track, with_proxy, with_proxy_url};
use crate::sources::{
    QueryType, SearchKind,
    tests::{fake_yt_dlp, logged, runs},
    youtube::{Clients, YoutubeError, resolve, resolve_with},
};

const LIVE_JSON: &str =
    r#"{"_type": "video", "id": "jfKfPfyJRdk", "title": "Radio", "live_status": "is_live"}"#;

const PLAYLIST_WITH_LIVE_JSON: &str = r#"{
    "_type": "playlist",
    "title": "Mix",
    "playlist_count": 2,
    "entries": [
        {"id": "jfKfPfyJRdk", "title": "Radio", "live_status": "is_live"},
        {"id": "5NV6Rdv1a3I", "title": "Get Lucky", "live_status": "not_live"}
    ]
}"#;

#[tokio::test]
async fn a_live_stream_is_refused_when_the_proxy_does_not_reach_ffmpeg() {
    let (_dir, path) = fake_yt_dlp(&printing(LIVE_JSON));
    let query = QueryType::Phrase("lofi radio".to_owned());
    let err = resolve_with(
        &path,
        &with_proxy(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, YoutubeError::LiveThroughProxy), "{err:?}");
    assert_eq!(
        err.to_string(),
        "live streams cannot play through the proxy"
    );
    let http = with_proxy_url("http://127.0.0.1:8080");
    assert!(
        resolve_with(
            &path,
            &http,
            &query,
            SearchKind::Track,
            LIMIT,
            Clients::Default
        )
        .await
        .is_ok()
    );
    assert!(
        resolve_with(
            &path,
            &config(),
            &query,
            SearchKind::Track,
            LIMIT,
            Clients::Default
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn a_playlist_leaves_its_live_streams_out_behind_such_a_proxy() {
    let (_dir, path) = fake_yt_dlp(&printing(PLAYLIST_WITH_LIVE_JSON));
    let link =
        Url::parse("https://www.youtube.com/playlist?list=PLx0sYbCqOb8TBPRdmBHs5Iftvv9TPboYG")
            .unwrap();
    let query = QueryType::Link(link);
    let found = resolve_with(
        &path,
        &with_proxy(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap();
    let titles: Vec<&str> = found
        .tracks
        .iter()
        .map(|track| track.title.as_str())
        .collect();
    assert_eq!(titles, ["Get Lucky"]);
    let found = resolve_with(
        &path,
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap();
    assert_eq!(found.tracks.len(), 2);
}

const UPCOMING_JSON: &str =
    r#"{"_type": "video", "id": "jfKfPfyJRdk", "title": "Launch", "live_status": "is_upcoming"}"#;

#[test]
fn a_stream_that_has_not_started_is_refused() {
    let err = parse_output(UPCOMING_JSON.as_bytes()).unwrap_err();
    assert!(matches!(err, YoutubeError::Upcoming), "{err:?}");
    assert_eq!(
        err.to_string(),
        "this stream or premiere has not started yet"
    );
}

#[test]
fn streams_that_have_not_started_are_left_out_of_a_playlist() {
    let found = parse_output(
        br#"{"_type": "playlist", "title": "Mix", "entries": [
            {"id": "jfKfPfyJRdk", "title": "Launch", "live_status": "is_upcoming"},
            {"id": "5NV6Rdv1a3I", "title": "Get Lucky", "live_status": null}
        ]}"#,
    )
    .unwrap();
    assert_eq!(found.tracks, [track("5NV6Rdv1a3I", "Get Lucky")]);
    let err = parse_output(
        br#"{"_type": "playlist", "title": "Mix", "entries": [
            {"id": "jfKfPfyJRdk", "title": "Launch", "live_status": "is_upcoming"}
        ]}"#,
    )
    .unwrap_err();
    assert!(matches!(err, YoutubeError::Upcoming), "{err:?}");
}

#[tokio::test]
async fn a_playlist_of_live_and_upcoming_streams_gives_the_first_refusal() {
    let (_dir, path) = fake_yt_dlp(&printing(
        r#"{"_type": "playlist", "title": "Mix", "entries": [
            {"id": "jfKfPfyJRdk", "title": "Radio", "live_status": "is_live"},
            {"id": "5NV6Rdv1a3I", "title": "Launch", "live_status": "is_upcoming"}
        ]}"#,
    ));
    let query = QueryType::Phrase("radio".to_owned());
    let err = resolve_with(
        &path,
        &with_proxy(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, YoutubeError::LiveThroughProxy), "{err:?}");
}

#[tokio::test]
async fn an_upcoming_video_is_not_retried() {
    for reason in [
        "This live event will begin in 3 hours.",
        "Premieres in 2 days",
        "Premiere will begin shortly",
    ] {
        let (dir, path) = fake_yt_dlp(&logged(&format!(
            "echo 'ERROR: [youtube] jfKfPfyJRdk: {reason}' >&2; exit 1"
        )));
        let query = QueryType::Phrase("x".to_owned());
        let result = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None).await;
        assert!(matches!(result, Err(YoutubeError::Upcoming)), "{result:?}");
        assert_eq!(runs(&dir).len(), 1, "{reason}");
    }
}
