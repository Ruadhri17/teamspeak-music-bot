use std::path::Path;

use url::Url;

use super::{
    DRM, GEO, NO_FORMAT, NOT_FOUND, answering, checked, expanded, fake_yt_dlp, id, lasting, lines,
    printing, resolve_with, track, with_formats,
};
use crate::sources::{
    Found, Location, QueryType, SearchKind,
    soundcloud::{SoundcloudError, link::LinkError, output::CHECKED_LINE, stream::STREAM_FORMAT},
    tests::runs,
};

fn phrase() -> QueryType {
    QueryType::Phrase("get lucky".to_owned())
}

fn search_run() -> String {
    format!(
        "--ignore-config --no-warnings --simulate --output-na-placeholder null \
         --print pre_process:{CHECKED_LINE} --format {STREAM_FORMAT} --ignore-errors \
         --max-downloads 1 -- scsearch5:get lucky"
    )
}

fn stopping_after(output: &[String], errors: &[&str]) -> String {
    let errors: String = errors
        .iter()
        .map(|error| format!("echo '{error}' >&2\n"))
        .collect();
    format!("{errors}{}\nexit 101", printing(&lines(output)))
}

const PREVIEW_ERROR: &str = "ERROR: [soundcloud] 11: Requested format is not available";

#[tokio::test]
async fn phrase_is_one_run_that_stops_at_the_first_result_it_can_play() {
    let (dir, path) = fake_yt_dlp(&stopping_after(
        &[
            checked("11", "Preview", &["hls_mp3_1_0_preview"]),
            checked("22", "Get Lucky", &["hls_aac_96k"]),
        ],
        &[PREVIEW_ERROR],
    ));
    let found = resolve_with(&path, phrase(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("22", "Get Lucky")));
    assert_eq!(runs(&dir), [search_run()]);
}

#[tokio::test]
async fn search_skips_the_results_it_cannot_play() {
    let (dir, path) = fake_yt_dlp(&stopping_after(
        &[
            checked("11", "Preview", &["hls_mp3_1_0_preview"]),
            checked("33", "Original only", &["download"]),
            checked("44", "Get Lucky", &["hls_aac_96k"]),
        ],
        &[
            PREVIEW_ERROR,
            "ERROR: [soundcloud] 22: This video is not available from your location due to geo restriction",
            "ERROR: [soundcloud] 55: This video is DRM protected",
            "ERROR: [soundcloud] 33: Requested format is not available",
        ],
    ));
    let found = resolve_with(&path, phrase(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("44", "Get Lucky")));
    assert_eq!(runs(&dir).len(), 1);
}

#[tokio::test]
async fn search_with_nothing_to_play_tells_the_refusal_of_the_first_result_it_read() {
    let script = format!(
        "{}\n{GEO}",
        printing(&lines(&[
            checked("22", "Preview", &["hls_mp3_1_0_preview"]),
            checked("33", "Original only", &["download"]),
        ]))
    );
    let (_dir, path) = fake_yt_dlp(&script);
    let result = resolve_with(&path, phrase(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Preview)),
        "{result:?}"
    );
}

#[tokio::test]
async fn search_whose_results_could_not_be_read_tells_why() {
    for (script, check) in [
        (GEO.to_owned(), "geo"),
        (DRM.to_owned(), "drm"),
        (NO_FORMAT.to_owned(), "no stream"),
        (NOT_FOUND.to_owned(), "failed"),
        ("exit 0".to_owned(), "nothing"),
    ] {
        let (_dir, path) = fake_yt_dlp(&script);
        let result = resolve_with(&path, phrase(), SearchKind::Track).await;
        let expected = match check {
            "geo" => matches!(result, Err(SoundcloudError::GeoBlocked)),
            "drm" => matches!(result, Err(SoundcloudError::Drm)),
            "no stream" => matches!(result, Err(SoundcloudError::NoStream)),
            "failed" => matches!(result, Err(SoundcloudError::Failed { .. })),
            _ => matches!(result, Err(SoundcloudError::NoResults)),
        };
        assert!(expected, "{check}: {result:?}");
    }
}

#[tokio::test]
async fn search_that_stalls_is_a_timeout() {
    let (_dir, path) = fake_yt_dlp("exec sleep 30");
    let result = resolve_with(&path, phrase(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Timeout)),
        "{result:?}"
    );
}

#[tokio::test]
async fn search_that_fails_after_a_playable_result_plays_it() {
    let line = checked("22", "Get Lucky", &["hls_aac_96k"]);
    let (_dir, path) = fake_yt_dlp(&format!("{}\n{NOT_FOUND}", printing(&line)));
    let found = resolve_with(&path, phrase(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found, Found::track(track("22", "Get Lucky")));
}

#[tokio::test]
async fn only_a_search_takes_the_end_after_its_first_result_as_success() {
    let line = checked("88335161", "Jingle", &["hls_aac_96k"]);
    let (_dir, path) = fake_yt_dlp(&stopping_after(&[line], &[]));
    let result = resolve_with(&path, track_link(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Failed { .. })),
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
async fn real_search_skips_a_preview_in_one_run() {
    let found = resolve_with(
        Path::new("yt-dlp"),
        QueryType::Phrase("daft punk around the world".to_owned()),
        SearchKind::Track,
    )
    .await
    .unwrap();
    assert_eq!(found.tracks.len(), 1);
    let Location::Soundcloud { id: found_id, .. } = &found.tracks[0].location else {
        panic!("{found:?}");
    };
    assert_ne!(*found_id, id("254112221"));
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
