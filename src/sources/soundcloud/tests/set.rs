use std::{
    num::NonZeroUsize,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

use url::Url;

use super::{
    GEO, LIMIT, NOT_FOUND, answering, checked, failing_after, fake_yt_dlp, lasting, lines,
    numbered, numbered_tracks, part, printing, resolve_in_parts, resolve_with, set_details,
    set_line, set_link, set_part, track, track_line, with_formats,
};
use crate::sources::{
    Found, Playlist, QueryType, SearchKind,
    soundcloud::{SoundcloudError, resolve},
    tests::runs,
};

#[tokio::test]
async fn a_set_link_reads_its_tracks_without_formats() {
    let set = lines(&[
        track_line("1", "One", 100.0),
        track_line("2", "Two", 100.0),
        set_line("Chill Guitar", 2),
    ]);
    let (dir, path) = fake_yt_dlp(&printing(&set));
    let found = resolve_with(&path, set_link(), SearchKind::Album)
        .await
        .unwrap();
    assert_eq!(found.tracks.len(), 2);
    assert_eq!(runs(&dir), [set_details()]);
}

#[tokio::test]
async fn a_long_set_sends_its_first_part_before_it_reads_the_rest() {
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &part(1..=10, 180.0, 25)),
        ("11:60", &part(11..=25, 180.0, 25)),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    let found = found.unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].tracks, numbered_tracks(1..=10, 180.0));
    assert_eq!(found.tracks, numbered_tracks(11..=25, 180.0));
    let mix = Playlist {
        title: "Mix".to_owned(),
        total: Some(25),
    };
    assert_eq!(parts[0].playlist.as_ref(), Some(&mix));
    assert_eq!(found.playlist, Some(mix));
    assert_eq!(runs(&dir), [set_part("1:10"), set_part("11:60")]);
}

#[tokio::test]
async fn a_set_in_parts_stops_at_the_limit() {
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &part(1..=10, 180.0, 25)),
        ("11:15", &part(11..=15, 180.0, 25)),
    ]));
    let (found, parts) = resolve_in_parts(&path, 15).await;
    assert_eq!(found.unwrap().tracks, numbered_tracks(11..=15, 180.0));
    assert_eq!(parts.len(), 1);
    assert_eq!(runs(&dir), [set_part("1:10"), set_part("11:15")]);
}

#[tokio::test]
async fn a_part_with_nothing_to_play_does_not_end_the_set() {
    let checks = lines(&[
        checked("1", "t1", &["hls_mp3_1_0_preview"]),
        checked("2", "t2", &["hls_mp3_1_0_preview"]),
    ]);
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &part(1..=2, 30.0, 12)),
        ("11:60", &part(11..=12, 180.0, 12)),
        ("api.soundcloud.com/tracks", &printing(&checks)),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert_eq!(found.unwrap().tracks, numbered_tracks(11..=12, 180.0));
    assert!(parts.is_empty());
}

#[tokio::test]
async fn a_set_of_previews_in_every_part_is_refused() {
    let checks = lines(&[
        checked("1", "t1", &["hls_mp3_1_0_preview"]),
        checked("11", "t11", &["hls_mp3_1_0_preview"]),
    ]);
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &part(1..=1, 30.0, 11)),
        ("11:60", &part(11..=11, 30.0, 11)),
        ("api.soundcloud.com/tracks", &printing(&checks)),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert!(matches!(found, Err(SoundcloudError::Preview)), "{found:?}");
    assert!(parts.is_empty());
}

#[tokio::test]
async fn a_part_that_fails_after_one_went_out_ends_the_set_with_its_error() {
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &part(1..=10, 180.0, 25)),
        ("11:60", NOT_FOUND),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert!(
        matches!(found, Err(SoundcloudError::Failed { .. })),
        "{found:?}"
    );
    assert_eq!(parts.len(), 1);
}

#[tokio::test]
async fn a_set_without_a_count_is_read_until_a_part_lists_nothing() {
    let unknown = r#"{"kind": "set", "title": "Mix", "count": null}"#.to_owned();
    let mut first = numbered(1..=10, 180.0);
    first.push(unknown.clone());
    let mut second = numbered(11..=15, 180.0);
    second.push(unknown.clone());
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("61:100", &printing(&unknown)),
        ("1:10", &printing(&lines(&first))),
        ("11:60", &printing(&lines(&second))),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    let found = found.unwrap();
    assert!(found.tracks.is_empty());
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1].tracks, numbered_tracks(11..=15, 180.0));
    assert_eq!(
        runs(&dir),
        [set_part("1:10"), set_part("11:60"), set_part("61:100")]
    );
}

#[tokio::test]
async fn a_set_without_a_count_ends_at_a_part_that_lists_nothing() {
    let unknown = r#"{"kind": "set", "title": "Mix", "count": null}"#.to_owned();
    let mut first = numbered(1..=10, 180.0);
    first.push(unknown.clone());
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("11:60", &printing(&unknown)),
        ("1:10", &printing(&lines(&first))),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert!(found.unwrap().tracks.is_empty());
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].tracks, numbered_tracks(1..=10, 180.0));
    assert_eq!(runs(&dir), [set_part("1:10"), set_part("11:60")]);
}

#[tokio::test]
async fn a_set_that_ends_with_its_first_part_is_read_once() {
    let (dir, path) = fake_yt_dlp(&answering(&[("1:10", &part(1..=10, 180.0, 10))]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert_eq!(found.unwrap().tracks, numbered_tracks(1..=10, 180.0));
    assert!(parts.is_empty());
    assert_eq!(runs(&dir), [set_part("1:10")]);
}

#[tokio::test]
async fn a_part_that_lists_no_track_does_not_end_a_set_with_a_count() {
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("1:10", &failing_after(&set_line("Mix", 12))),
        ("11:60", &part(11..=12, 180.0, 12)),
    ]));
    let (found, parts) = resolve_in_parts(&path, 100).await;
    assert_eq!(found.unwrap().tracks, numbered_tracks(11..=12, 180.0));
    assert!(parts.is_empty());
    assert_eq!(runs(&dir), [set_part("1:10"), set_part("11:60")]);
}

#[tokio::test]
async fn a_set_nobody_takes_parts_of_is_read_in_one_run() {
    let (dir, path) = fake_yt_dlp(&answering(&[("1:100", &part(1..=25, 180.0, 25))]));
    let found = resolve(&path, &set_link(), SearchKind::Track, LIMIT, None)
        .await
        .unwrap();
    assert_eq!(found.tracks, numbered_tracks(1..=25, 180.0));
    assert_eq!(runs(&dir), [set_part("1:100")]);
}

#[tokio::test]
async fn a_set_checks_its_doubtful_tracks_in_one_run() {
    let set = lines(&[
        track_line("11", "One", 100.0),
        track_line("22", "Jingle", 30.0),
        track_line("33", "Preview", 30.0),
        track_line("44", "Gone", 30.0),
        set_line("Mix", 4),
    ]);
    let checks = lines(&[
        checked("22", "Jingle", &["hls_aac_96k"]),
        checked("33", "Preview", &["hls_mp3_1_0_preview"]),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("sets/chill-guitar", &printing(&set)),
        ("tracks/22", &failing_after(&checks)),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(
        found.tracks,
        [
            lasting(100.0, track("11", "One")),
            lasting(30.0, track("22", "Jingle"))
        ]
    );
    assert_eq!(
        runs(&dir),
        [
            set_details(),
            with_formats(
                "https://api.soundcloud.com/tracks/22 https://api.soundcloud.com/tracks/33 \
                 https://api.soundcloud.com/tracks/44"
            )
        ]
    );
}

#[tokio::test]
async fn a_set_keeps_its_tracks_when_no_doubtful_one_can_be_checked() {
    let set = lines(&[
        track_line("11", "One", 180.0),
        track_line("22", "Blocked", 30.0),
        set_line("Mix", 2),
    ]);
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("sets/chill-guitar", &printing(&set)),
        ("tracks/22", GEO),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found.tracks, [lasting(180.0, track("11", "One"))]);
}

#[tokio::test]
async fn a_set_keeps_its_tracks_when_checking_stalls() {
    let set = lines(&[
        track_line("11", "One", 180.0),
        track_line("22", "Doubtful", 30.0),
        set_line("Mix", 2),
    ]);
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("sets/chill-guitar", &printing(&set)),
        ("tracks/22", "exec sleep 30"),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found.tracks, [lasting(180.0, track("11", "One"))]);
}

#[tokio::test]
async fn a_track_a_set_holds_twice_is_checked_once_and_kept_twice() {
    let set = lines(&[
        track_line("11", "One", 180.0),
        track_line("22", "Jingle", 30.0),
        track_line("33", "Two", 180.0),
        track_line("22", "Jingle", 30.0),
        set_line("Mix", 4),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[
        ("sets/chill-guitar", &printing(&set)),
        (
            "tracks/22",
            &printing(&checked("22", "Jingle", &["hls_aac_96k"])),
        ),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(
        found.tracks,
        [
            lasting(180.0, track("11", "One")),
            lasting(30.0, track("22", "Jingle")),
            lasting(180.0, track("33", "Two")),
            lasting(30.0, track("22", "Jingle"))
        ]
    );
    assert_eq!(
        runs(&dir),
        [
            set_details(),
            with_formats("https://api.soundcloud.com/tracks/22")
        ]
    );
}

#[tokio::test]
async fn a_stalled_check_keeps_the_tracks_checked_before_it() {
    let set = lines(&[
        track_line("11", "One", 180.0),
        track_line("22", "Jingle", 30.0),
        track_line("33", "Stuck", 30.0),
        set_line("Mix", 3),
    ]);
    let check = format!(
        "{}\nprintf '%s' '{{\"kind\":\"checked\",\"id\":\"33\"'\nexec sleep 30",
        printing(&checked("22", "Jingle", &["hls_aac_96k"]))
    );
    let (_dir, path) = fake_yt_dlp(&answering(&[
        ("sets/chill-guitar", &printing(&set)),
        ("tracks/22", &check),
    ]));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(
        found.tracks,
        [
            lasting(180.0, track("11", "One")),
            lasting(30.0, track("22", "Jingle"))
        ]
    );
}

#[tokio::test]
async fn errors_of_unreadable_tracks_keep_a_set_from_stalling() {
    let set = lines(&[track_line("6", "Six", 100.0), set_line("Mix", 6)]);
    let (_dir, path) = fake_yt_dlp(&format!(
        "for i in 1 2 3 4 5; do sleep 0.2; echo \"ERROR: [soundcloud] $i: HTTP Error 404: Not Found\" >&2; done\n{}\nexit 1",
        printing(&set)
    ));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(found.tracks, [lasting(100.0, track("6", "Six"))]);
}

#[tokio::test]
async fn a_set_with_an_unreadable_track_gives_the_others() {
    let set = lines(&[
        track_line("1", "One", 100.0),
        track_line("3", "Three", 100.0),
        set_line("Chill Guitar", 3),
    ]);
    let (_dir, path) = fake_yt_dlp(&failing_after(&set));
    let found = resolve_with(&path, set_link(), SearchKind::Track)
        .await
        .unwrap();
    assert_eq!(
        found,
        Found {
            tracks: vec![
                lasting(100.0, track("1", "One")),
                lasting(100.0, track("3", "Three"))
            ],
            playlist: Some(Playlist {
                title: "Chill Guitar".to_owned(),
                total: Some(3),
            }),
        }
    );
}

#[tokio::test]
async fn a_set_that_cannot_be_read_is_a_failure() {
    let (_dir, path) = fake_yt_dlp(NOT_FOUND);
    let result = resolve_with(&path, set_link(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Failed { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_set_that_stalls_ends_long_before_its_whole_time() {
    let (_dir, path) = fake_yt_dlp(&format!(
        "{}\nexec sleep 30",
        printing(&track_line("1", "One", 100.0))
    ));
    let started = Instant::now();
    let result = resolve_with(&path, set_link(), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Timeout)),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_set_gives_its_tracks() {
    crate::sources::yt_dlp::use_real_timeouts();
    let url = Url::parse("https://soundcloud.com/nocopyrightsounds/sets/ncs-best-of-2024").unwrap();
    let found = resolve(
        Path::new("yt-dlp"),
        &QueryType::Link(url),
        SearchKind::Track,
        NonZeroUsize::new(3).unwrap(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(found.tracks.len(), 3);
    assert!(found.tracks.iter().all(|track| !track.title.is_empty()));
    assert!(found.tracks.iter().all(|track| track.duration.is_some()));
    let playlist = found.playlist.unwrap();
    assert!(!playlist.title.is_empty());
    assert!(playlist.total.unwrap() > 3);
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_set_is_read_in_parts() {
    crate::sources::yt_dlp::use_real_timeouts();
    let url = Url::parse("https://soundcloud.com/nocopyrightsounds/sets/ncs-best-of-2024").unwrap();
    let started = Instant::now();
    let first = Mutex::new(None);
    let early = |found: Found| {
        first
            .lock()
            .unwrap()
            .get_or_insert((started.elapsed(), found.tracks.len()));
    };
    let found = resolve(
        Path::new("yt-dlp"),
        &QueryType::Link(url),
        SearchKind::Track,
        NonZeroUsize::new(15).unwrap(),
        Some(&early),
    )
    .await
    .unwrap();
    let (after, len) = first.into_inner().unwrap().unwrap();
    println!(
        "first part of {len} tracks after {after:?}, the rest after {:?}",
        started.elapsed()
    );
    assert_eq!(len, 10);
    assert_eq!(found.tracks.len(), 5);
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_set_of_previews_is_refused() {
    crate::sources::yt_dlp::use_real_timeouts();
    let url = Url::parse("https://soundcloud.com/lofi_girl/sets/chill-guitar").unwrap();
    let found = resolve(
        Path::new("yt-dlp"),
        &QueryType::Link(url),
        SearchKind::Track,
        NonZeroUsize::new(3).unwrap(),
        None,
    )
    .await;
    assert!(matches!(found, Err(SoundcloudError::Preview)), "{found:?}");
}
