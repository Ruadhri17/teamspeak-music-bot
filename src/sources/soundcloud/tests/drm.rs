use std::{collections::HashSet, num::NonZeroUsize, path::Path};

use url::Url;

use super::{
    answering, checked, drm_error, failing_after, fake_yt_dlp, lasting, lines, numbered_tracks,
    part, printing, resolve_in_parts, resolve_with, set_details, set_line, set_link, track,
    track_line, with_formats,
};
use crate::sources::{
    QueryType, SearchKind,
    soundcloud::{SoundcloudError, output::drm_protected, resolve},
    tests::runs,
};

fn drm_warning(id: &str) -> String {
    format!("echo 'WARNING: [soundcloud] {id}: This video is DRM protected' >&2")
}

#[test]
fn drm_warnings_name_their_tracks() {
    let warnings = "WARNING: [soundcloud] 11: This video is DRM protected\n\
                    WARNING: No video formats found!\n\
                    WARNING: Requested format is not available\n\
                    WARNING: [soundcloud] x: This video is DRM protected\n\
                    WARNING: [soundcloud] 22: HTTP Error 404, This video is DRM protected\n\
                    WARNING: [soundcloud] 33: this video is drm protected";
    assert_eq!(
        drm_protected(warnings),
        HashSet::from(["11".to_owned(), "33".to_owned()])
    );
    assert!(drm_protected("").is_empty());
}

fn track_urls(ids: &[&str]) -> String {
    ids.iter()
        .map(|id| format!("https://api.soundcloud.com/tracks/{id}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test]
async fn the_drm_tracks_of_a_set_are_left_out() {
    let set = lines(&[
        track_line("1", "One", 200.0),
        track_line("2", "Two", 200.0),
        track_line("3", "Three", 200.0),
        set_line("Label EP", 3),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &format!("{}\n{}", drm_warning("2"), printing(&set))),
        ("api.soundcloud.com/tracks", &drm_error(&["2"])),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Album)
        .await
        .unwrap();
    assert_eq!(
        found.tracks,
        [
            lasting(200.0, track("1", "One")),
            lasting(200.0, track("3", "Three"))
        ]
    );
    assert_eq!(
        runs(&dir),
        [set_details(), with_formats(&track_urls(&["2"]))]
    );
}

#[tokio::test]
async fn a_track_with_a_drm_warning_and_plain_streams_too_plays() {
    let set = lines(&[
        track_line("1", "One", 200.0),
        track_line("2", "Two", 200.0),
        set_line("Label EP", 2),
    ]);
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &format!("{}\n{}", drm_warning("1"), printing(&set))),
        (
            "api.soundcloud.com/tracks",
            &printing(&checked("1", "One", &["hls_aac_160k"])),
        ),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Album)
        .await
        .unwrap();
    assert_eq!(
        found.tracks,
        [
            lasting(200.0, track("1", "One")),
            lasting(200.0, track("2", "Two"))
        ]
    );
}

#[tokio::test]
async fn a_drm_track_of_the_length_of_a_preview_is_checked_once() {
    let set = lines(&[
        track_line("1", "One", 30.0),
        track_line("2", "Two", 200.0),
        track_line("1", "One", 30.0),
        set_line("Label EP", 3),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &format!("{}\n{}", drm_warning("1"), printing(&set))),
        ("api.soundcloud.com/tracks", &drm_error(&["1"])),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Album)
        .await
        .unwrap();
    assert_eq!(found.tracks, [lasting(200.0, track("2", "Two"))]);
    assert_eq!(
        runs(&dir),
        [set_details(), with_formats(&track_urls(&["1"]))]
    );
}

#[tokio::test]
async fn the_drm_warnings_of_a_run_that_failed_still_count() {
    let set = lines(&[
        track_line("1", "One", 200.0),
        track_line("2", "Two", 200.0),
        set_line("Label EP", 3),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        (
            "1:10",
            &format!("{}\n{}", drm_warning("2"), failing_after(&set)),
        ),
        ("api.soundcloud.com/tracks", &drm_error(&["2"])),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Album)
        .await
        .unwrap();
    assert_eq!(found.tracks, [lasting(200.0, track("1", "One"))]);
    assert_eq!(
        runs(&dir),
        [set_details(), with_formats(&track_urls(&["2"]))]
    );
}

#[tokio::test]
async fn a_set_of_drm_tracks_is_refused() {
    let set = lines(&[
        track_line("1", "One", 200.0),
        track_line("2", "Two", 200.0),
        set_line("Label EP", 2),
    ]);
    let script = format!(
        "{}\n{}\n{}",
        drm_warning("1"),
        drm_warning("2"),
        printing(&set)
    );
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &script),
        ("api.soundcloud.com/tracks", &drm_error(&["1", "2"])),
    ]));
    let result = resolve_with(&path, set_link(), SearchKind::Album).await;
    assert!(matches!(result, Err(SoundcloudError::Drm)), "{result:?}");
}

#[tokio::test]
async fn a_part_of_drm_tracks_does_not_end_the_set() {
    let first = format!("{}\n{}", drm_warning("1"), part(1..=1, 180.0, 11));
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &first),
        ("11:60", &part(11..=11, 180.0, 11)),
        ("api.soundcloud.com/tracks", &drm_error(&["1"])),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert_eq!(found.unwrap().tracks, numbered_tracks(11..=11, 180.0));
    assert!(parts.is_empty());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_set_of_drm_tracks_is_refused() {
    crate::sources::yt_dlp::use_real_timeouts();
    let url = Url::parse("https://soundcloud.com/filthonacid/sets/ghosts-of-amsterdam").unwrap();
    let found = resolve(
        Path::new("yt-dlp"),
        &QueryType::Link(url),
        SearchKind::Track,
        NonZeroUsize::new(3).unwrap(),
        None,
    )
    .await;
    assert!(matches!(found, Err(SoundcloudError::Drm)), "{found:?}");
}
