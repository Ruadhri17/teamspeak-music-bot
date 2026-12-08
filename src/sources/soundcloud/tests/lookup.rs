use std::path::Path;

use url::Url;

use super::{
    DRM, GEO, NO_FORMAT, NOT_FOUND, answering, checked, drm_error, expanded, fake_yt_dlp, id,
    lasting, printing, resolve_with, result, results, track, with_formats,
};
use crate::sources::{
    Found, Location, QueryType, SearchKind,
    soundcloud::{SoundcloudError, link::LinkError, output::CHECKED_LINE},
    tests::runs,
};

const SEARCH: &str =
    "--ignore-config --no-warnings --flat-playlist --dump-single-json -- scsearch5:get lucky";

fn phrase() -> QueryType {
    QueryType::Phrase("get lucky".to_owned())
}

#[tokio::test]
async fn phrase_is_a_quick_search_then_its_first_result_with_formats() {
    let found_results = results(&[
        result("22", "Get Lucky", 246.0),
        result("33", "Other", 99.0),
    ]);
    let line = checked("22", "Get Lucky", &["hls_aac_96k"]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("scsearch", &printing(&found_results)),
        ("tracks/22", &printing(&line)),
    ]));
    let found = resolve_with(&path, phrase(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("22", "Get Lucky")));
    assert_eq!(
        runs(&dir),
        [
            SEARCH.to_owned(),
            with_formats("https://api.soundcloud.com/tracks/22")
        ]
    );
}

#[tokio::test]
async fn search_skips_the_results_it_cannot_play() {
    let found_results = results(&[
        result("11", "Preview", 30.0),
        result("22", "Blocked", 200.0),
        result("33", "Gone", 200.0),
        result("55", "Encrypted", 200.0),
        result("44", "Get Lucky", 246.0),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("scsearch", &printing(&found_results)),
        (
            "tracks/11",
            &printing(&checked("11", "Preview", &["hls_mp3_1_0_preview"])),
        ),
        ("tracks/22", GEO),
        ("tracks/33", NOT_FOUND),
        ("tracks/55", &drm_error(&["55"])),
        (
            "tracks/44",
            &printing(&checked("44", "Get Lucky", &["hls_aac_96k"])),
        ),
    ]));
    let found = resolve_with(&path, phrase(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("44", "Get Lucky")));
    assert_eq!(runs(&dir).len(), 6);
}

#[tokio::test]
async fn search_with_nothing_to_play_tells_why_its_best_match_failed() {
    let found_results = results(&[
        result("11", "Blocked", 200.0),
        result("22", "Preview", 30.0),
    ]);
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("scsearch", &printing(&found_results)),
        ("tracks/11", GEO),
        (
            "tracks/22",
            &printing(&checked("22", "Preview", &["hls_mp3_1_0_preview"])),
        ),
    ]));
    let result = resolve_with(&path, phrase(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::GeoBlocked)),
        "{result:?}"
    );
}

#[tokio::test]
async fn album_and_playlist_phrases_are_refused_without_a_run() {
    let (dir, path) = fake_yt_dlp("exit 1");
    for kind in [SearchKind::Album, SearchKind::Playlist] {
        let result = resolve_with(&path, QueryType::Phrase("x".to_owned()), kind).await;
        assert!(
            matches!(result, Err(SoundcloudError::NoListSearch)),
            "{result:?}"
        );
    }
    assert!(!dir.path().join("runs").exists());
}

fn track_link() -> QueryType {
    QueryType::Link(Url::parse("https://soundcloud.com/eldjkb/get-lucky?si=x").unwrap())
}

#[tokio::test]
async fn a_track_link_gives_its_length() {
    assert!(CHECKED_LINE.contains(r#""duration": %(duration)j"#));
    let line = r#"{"kind": "checked", "id": "88335161", "title": "Jingle", "duration": 246.4, "formats": ["hls_aac_96k"]}"#;
    let (_dir, path) = fake_yt_dlp(&printing(line));
    let found = resolve_with(&path, track_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(
        found,
        Found::track(lasting(246.4, track("88335161", "Jingle")))
    );
}

#[tokio::test]
async fn a_track_link_is_read_with_its_formats() {
    let line = checked("88335161", "Jingle", &["hls_aac_96k"]);
    let (dir, path) = fake_yt_dlp(&printing(&line));
    let found = resolve_with(&path, track_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("88335161", "Jingle")));
    assert_eq!(
        runs(&dir),
        [with_formats("https://soundcloud.com/eldjkb/get-lucky")]
    );
}

#[tokio::test]
async fn a_track_link_the_bot_cannot_play_is_refused() {
    for (script, check) in [
        (
            printing(&checked("1", "Preview", &["hls_mp3_1_0_preview"])),
            "preview",
        ),
        (GEO.to_owned(), "geo"),
        (NO_FORMAT.to_owned(), "no stream"),
        (DRM.to_owned(), "drm"),
        (NOT_FOUND.to_owned(), "failed"),
    ] {
        let (_dir, path) = fake_yt_dlp(&script);
        let result = resolve_with(&path, track_link(), SearchKind::Track).await;
        let expected = match check {
            "preview" => matches!(result, Err(SoundcloudError::Preview)),
            "geo" => matches!(result, Err(SoundcloudError::GeoBlocked)),
            "no stream" => matches!(result, Err(SoundcloudError::NoStream)),
            "drm" => matches!(result, Err(SoundcloudError::Drm)),
            _ => matches!(result, Err(SoundcloudError::Failed { .. })),
        };
        assert!(expected, "{check}: {result:?}");
    }
}

fn short_link() -> QueryType {
    QueryType::Link(Url::parse("https://on.soundcloud.com/AbCd123").unwrap())
}

const EXPAND: &str = "--ignore-config --no-warnings --dump-single-json --flat-playlist \
     --playlist-items 1 --ignore-no-formats-error --extractor-args soundcloud:formats=none \
     -- https://on.soundcloud.com/AbCd123";

#[tokio::test]
async fn a_short_link_to_a_profile_is_refused_before_it_is_read() {
    let (dir, path) = fake_yt_dlp(&printing(&expanded("https://soundcloud.com/kbass")));
    let result = resolve_with(&path, short_link(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Link(LinkError::NotTrackOrSet))),
        "{result:?}"
    );
    assert_eq!(runs(&dir), [EXPAND]);
}

#[tokio::test]
async fn a_short_link_to_a_track_reads_the_track_it_leads_to() {
    let line = checked("88335161", "Get Lucky", &["hls_aac_96k"]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        (
            "on.soundcloud.com",
            &printing(&expanded("https://soundcloud.com/eldjkb/get-lucky")),
        ),
        ("eldjkb/get-lucky", &printing(&line)),
    ]));
    let found = resolve_with(&path, short_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("88335161", "Get Lucky")));
    assert_eq!(
        runs(&dir),
        [
            EXPAND.to_owned(),
            with_formats("https://soundcloud.com/eldjkb/get-lucky")
        ]
    );
}

#[tokio::test]
async fn a_bad_link_is_refused_without_a_run() {
    let (dir, path) = fake_yt_dlp("exit 1");
    let url = Url::parse("https://soundcloud.com/lofi_girl/likes").unwrap();
    let result = resolve_with(&path, QueryType::Link(url), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Link(LinkError::NotTrackOrSet))),
        "{result:?}"
    );
    assert!(!dir.path().join("runs").exists());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_search_finds_a_track() {
    let found = resolve_with(
        Path::new("yt-dlp"),
        QueryType::Phrase("daft punk get lucky".to_owned()),
        SearchKind::Track,
    )
    .await
    .unwrap();
    assert_eq!(found.tracks.len(), 1);
    assert!(matches!(
        found.tracks[0].location,
        Location::Soundcloud { .. }
    ));
    assert!(!found.tracks[0].title.is_empty());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_track_link_is_read_with_its_formats() {
    let url = Url::parse("https://soundcloud.com/eldjkb/get-lucky-original-version").unwrap();
    let found = resolve_with(Path::new("yt-dlp"), QueryType::Link(url), SearchKind::Track)
        .await
        .unwrap();
    let Location::Soundcloud { id: found_id, .. } = found.tracks[0].location else {
        panic!("{:?}", found.tracks[0].location);
    };
    assert_eq!(found_id, id("88335161"));
    assert_eq!(
        found.tracks[0].location.page().as_deref(),
        Some("https://soundcloud.com/eldjkb/get-lucky-original-version")
    );
    assert!(found.tracks[0].duration.is_some());
}
