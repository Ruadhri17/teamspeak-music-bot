use std::{
    collections::HashSet,
    fs,
    io::Read,
    num::NonZeroUsize,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use tempfile::TempDir;
use url::Url;

use super::runs;
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{
        Early, Found, Location, Playlist, QueryType, SearchKind, TrackRef,
        soundcloud::{
            CHECKED_LINE, InvalidId, LinkError, SET_LINE, SoundcloudError, SoundcloudLink,
            TRACK_LINE, TrackId, drm_protected, open, parse_expanded, parse_link, parse_search,
            parse_set, parse_track, resolve,
        },
    },
};

const LIMIT: NonZeroUsize = NonZeroUsize::new(100).unwrap();

fn id(text: &str) -> TrackId {
    text.parse().unwrap()
}

#[test]
fn digits_are_a_track_id() {
    assert_eq!(
        id("88335161").url(),
        "https://api.soundcloud.com/tracks/88335161"
    );
    assert_eq!(id("0").url(), "https://api.soundcloud.com/tracks/0");
}

#[test]
fn anything_else_is_an_invalid_track_id() {
    for text in [
        "",
        "+5",
        "-5",
        "12a",
        " 12",
        "1.5",
        "99999999999999999999999",
    ] {
        assert_eq!(text.parse::<TrackId>(), Err(InvalidId), "{text:?}");
    }
}

fn link(text: &str) -> Result<SoundcloudLink, LinkError> {
    parse_link(&Url::parse(text).unwrap())
}

#[test]
fn track_links_give_the_track_without_the_query() {
    for text in [
        "https://soundcloud.com/eldjkb/get-lucky-original-version",
        "https://www.soundcloud.com/eldjkb/get-lucky-original-version/",
        "https://m.soundcloud.com/eldjkb/get-lucky-original-version",
        "https://soundcloud.com/eldjkb/get-lucky-original-version?in=eldjkb/sets/mix&si=abc",
        "https://soundcloud.com/eldjkb/get-lucky-original-version#t=1:00",
    ] {
        assert_eq!(
            link(text),
            Ok(SoundcloudLink::Track(
                "https://soundcloud.com/eldjkb/get-lucky-original-version".to_owned()
            )),
            "{text}"
        );
    }
}

#[test]
fn set_links_give_the_set() {
    for text in [
        "https://soundcloud.com/lofi_girl/sets/chill-guitar",
        "https://m.soundcloud.com/lofi_girl/sets/chill-guitar?si=abc",
    ] {
        assert_eq!(
            link(text),
            Ok(SoundcloudLink::Set(
                "https://soundcloud.com/lofi_girl/sets/chill-guitar".to_owned()
            )),
            "{text}"
        );
    }
}

#[test]
fn short_links_are_left_to_yt_dlp() {
    assert_eq!(
        link("https://on.soundcloud.com/AbC123xyz?si=abc"),
        Ok(SoundcloudLink::Short(
            "https://on.soundcloud.com/AbC123xyz".to_owned()
        ))
    );
    assert_eq!(
        link("https://on.soundcloud.com/a/b"),
        Err(LinkError::NotTrackOrSet)
    );
    assert_eq!(
        link("https://on.soundcloud.com/"),
        Err(LinkError::NotTrackOrSet)
    );
}

#[test]
fn private_links_are_refused() {
    for text in [
        "https://soundcloud.com/user/track/s-AbCdEfGh",
        "https://soundcloud.com/user/sets/set/s-AbCdEfGh",
    ] {
        assert_eq!(link(text), Err(LinkError::Private), "{text}");
    }
}

#[test]
fn pages_of_users_and_of_the_site_are_not_tracks() {
    for text in [
        "https://soundcloud.com/",
        "https://soundcloud.com/lofi_girl",
        "https://soundcloud.com/lofi_girl/tracks",
        "https://soundcloud.com/lofi_girl/sets",
        "https://soundcloud.com/lofi_girl/albums",
        "https://soundcloud.com/lofi_girl/likes",
        "https://soundcloud.com/lofi_girl/popular-tracks",
        "https://soundcloud.com/discover",
        "https://soundcloud.com/search/sounds?q=x",
        "https://soundcloud.com/stations/track/user/track",
        "https://soundcloud.com/discover/sets/weekly",
        "https://soundcloud.com/a/b/c",
        "https://soundcloud.com/user/track/extra",
    ] {
        assert_eq!(link(text), Err(LinkError::NotTrackOrSet), "{text}");
    }
}

#[test]
fn parts_outside_the_alphabet_are_refused() {
    for text in [
        "https://soundcloud.com/user/tr%C3%A4ck",
        "https://soundcloud.com/user/track:1",
        "https://soundcloud.com/user/track.mp3",
        "https://soundcloud.com/user/%2E%2E",
    ] {
        assert_eq!(link(text), Err(LinkError::NotTrackOrSet), "{text}");
    }
}

#[test]
fn other_hosts_are_not_soundcloud() {
    for text in [
        "https://soundcloud.com.evil.example/user/track",
        "https://api.soundcloud.com/tracks/88335161",
        "https://w.soundcloud.com/player/?url=x",
        "https://youtu.be/5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), Err(LinkError::NotSoundcloud), "{text}");
    }
}

fn track(id_text: &str, title: &str) -> TrackRef {
    TrackRef {
        location: Location::Soundcloud {
            id: id(id_text),
            page: None,
        },
        title: title.to_owned(),
        artist: None,
        duration: None,
    }
}

fn lasting(seconds: f64, track: TrackRef) -> TrackRef {
    TrackRef {
        duration: Some(Duration::from_secs_f64(seconds)),
        ..track
    }
}

fn result(id: &str, title: &str, duration: f64) -> String {
    format!(r#"{{"_type": "url", "id": "{id}", "title": "{title}", "duration": {duration}}}"#)
}

fn results(entries: &[String]) -> String {
    format!(
        r#"{{"_type": "playlist", "id": "x", "title": "x", "entries": [{}]}}"#,
        entries.join(",")
    )
}

fn track_line(id: &str, title: &str, duration: f64) -> String {
    format!(r#"{{"kind": "track", "id": "{id}", "title": "{title}", "duration": {duration}}}"#)
}

fn set_line(title: &str, count: usize) -> String {
    format!(r#"{{"kind": "set", "title": "{title}", "count": {count}}}"#)
}

fn checked(id: &str, title: &str, formats: &[&str]) -> String {
    let formats: Vec<String> = formats
        .iter()
        .map(|format| format!(r#""{format}""#))
        .collect();
    format!(
        r#"{{"kind": "checked", "id": "{id}", "title": "{title}", "formats": [{}]}}"#,
        formats.join(",")
    )
}

fn lines(lines: &[String]) -> String {
    lines.join("\n")
}

fn track_result(output: &str) -> Result<Found, SoundcloudError> {
    parse_track(output.as_bytes())
}

fn set_result(set: &str, checks: &str) -> Result<Found, SoundcloudError> {
    parse_set(set.as_bytes())?.finish(checks.as_bytes())
}

#[test]
fn search_gives_its_results_in_order() {
    let json = results(&[
        result("1", "Preview", 30.0),
        result("2", "Get Lucky", 246.381),
        "null".to_owned(),
        result("3", "Other", 200.0),
    ]);
    assert_eq!(
        parse_search(json.as_bytes()).unwrap(),
        [id("1"), id("2"), id("3")]
    );
}

#[test]
fn empty_search_is_no_results() {
    for json in [results(&[]), results(&["null".to_owned()])] {
        let result = parse_search(json.as_bytes());
        assert!(
            matches!(result, Err(SoundcloudError::NoResults)),
            "{result:?}"
        );
    }
}

#[test]
fn a_track_with_a_stream_is_playable_whatever_its_length() {
    for formats in [
        &["hls_aac_96k"][..],
        &["hls_aac_160k", "hls_mp3_1_0_preview"],
        &["download", "http_mp3_128"],
    ] {
        assert_eq!(
            track_result(&checked("5", "Jingle", formats)).unwrap(),
            Found::track(track("5", "Jingle")),
            "{formats:?}"
        );
    }
}

#[test]
fn a_track_of_only_previews_is_a_preview() {
    for formats in [
        &["hls_mp3_1_0_preview", "http_mp3_1_0_preview"][..],
        &["download", "hls_aac_160k_preview"],
    ] {
        let result = track_result(&checked("1", "Anti-Hero", formats));
        assert!(
            matches!(result, Err(SoundcloudError::Preview)),
            "{formats:?}: {result:?}"
        );
    }
}

#[test]
fn a_track_without_a_stream_is_refused() {
    for formats in [&["download"][..], &[]] {
        let result = track_result(&checked("1", "Original", formats));
        assert!(
            matches!(result, Err(SoundcloudError::NoStream)),
            "{formats:?}: {result:?}"
        );
    }
    let line = r#"{"kind": "checked", "id": "1", "title": "No formats", "formats": null}"#;
    assert!(matches!(track_result(line), Err(SoundcloudError::NoStream)));
}

#[test]
fn only_tracks_of_the_length_of_a_preview_are_doubtful() {
    let set = lines(&[
        track_line("1", "One", 120.5),
        track_line("2", "Maybe", 30.0),
        track_line("3", "Short", 29.999),
        track_line("4", "Long", 30.001),
        r#"{"kind": "track", "id": "5", "title": "Unknown", "duration": null}"#.to_owned(),
        set_line("Mix", 5),
    ]);
    assert_eq!(
        parse_set(set.as_bytes()).unwrap().doubtful(),
        ["https://api.soundcloud.com/tracks/2"]
    );
}

#[test]
fn a_set_keeps_its_order_without_the_tracks_it_cannot_play() {
    let set = lines(&[
        track_line("1", "One", 120.5),
        track_line("2", "Jingle", 30.0),
        track_line("3", "Preview", 30.0),
        track_line("4", "Unread", 30.0),
        track_line("5", "Five", 30.5),
        set_line("Chill Guitar", 55),
    ]);
    let checks = lines(&[
        checked("3", "Preview", &["hls_mp3_1_0_preview"]),
        checked("2", "Jingle", &["hls_aac_96k"]),
    ]);
    assert_eq!(
        set_result(&set, &checks).unwrap(),
        Found {
            tracks: vec![
                lasting(120.5, track("1", "One")),
                lasting(30.0, track("2", "Jingle")),
                lasting(30.5, track("5", "Five"))
            ],
            playlist: Some(Playlist {
                title: "Chill Guitar".to_owned(),
                total: Some(55),
            }),
        }
    );
}

#[test]
fn a_set_without_its_own_line_keeps_its_tracks() {
    let set = track_line("1", "One", 120.5);
    assert_eq!(
        set_result(&set, "").unwrap(),
        Found {
            tracks: vec![lasting(120.5, track("1", "One"))],
            playlist: Some(Playlist {
                title: String::new(),
                total: None,
            }),
        }
    );
}

#[test]
fn a_set_of_only_previews_is_refused() {
    let set = lines(&[
        track_line("1", "A", 30.0),
        track_line("2", "B", 30.0),
        set_line("Her Loss", 16),
    ]);
    let checks = lines(&[
        checked("1", "A", &["hls_mp3_1_0_preview"]),
        checked("2", "B", &["hls_mp3_1_0_preview"]),
    ]);
    let result = set_result(&set, &checks);
    assert!(
        matches!(result, Err(SoundcloudError::Preview)),
        "{result:?}"
    );
}

#[test]
fn a_set_with_nothing_to_play_is_no_results() {
    for set in [
        set_line("Empty", 0),
        String::new(),
        lines(&[track_line("1", "A", 30.0), set_line("Unread", 1)]),
    ] {
        let result = set_result(&set, "");
        assert!(
            matches!(result, Err(SoundcloudError::NoResults)),
            "{set}: {result:?}"
        );
    }
}

#[test]
fn invalid_id_in_the_output_is_rejected() {
    for bad in ["", "abc", "1; rm -rf /", "-1"] {
        let set = set_result(&track_line(bad, "Song", 100.0), "");
        let track = track_result(&checked(bad, "Song", &["hls_aac_96k"]));
        for result in [set, track] {
            assert!(
                matches!(result, Err(SoundcloudError::InvalidId(_))),
                "{bad:?}: {result:?}"
            );
        }
        let search = parse_search(results(&[result(bad, "Song", 100.0)]).as_bytes());
        assert!(
            matches!(search, Err(SoundcloudError::InvalidId(_))),
            "{bad:?}: {search:?}"
        );
    }
}

#[test]
fn unknown_shapes_are_json_errors() {
    for output in [
        "not json",
        "NA",
        r#"{"kind": "video", "id": "1", "title": "x"}"#,
        r#"{"kind": "track", "id": "1"}"#,
        r#"{"id": "1", "title": "x"}"#,
    ] {
        let track = track_result(output);
        let set = parse_set(output.as_bytes()).map(|_| ());
        assert!(
            matches!(track, Err(SoundcloudError::Json(_))),
            "{output}: {track:?}"
        );
        assert!(matches!(set, Err(SoundcloudError::Json(_))), "{output}");
    }
    for (track, set, checks) in [
        (
            track_line("1", "x", 1.0),
            checked("1", "x", &[]),
            String::new(),
        ),
        (
            String::new(),
            track_line("1", "x", 30.0),
            track_line("1", "x", 30.0),
        ),
    ] {
        assert!(matches!(
            track_result(&track),
            Err(SoundcloudError::Json(_))
        ));
        assert!(matches!(
            set_result(&set, &checks),
            Err(SoundcloudError::Json(_))
        ));
    }
    for search in [
        r#"{"_type": "video", "id": "1"}"#,
        r#"{"_type": "playlist"}"#,
    ] {
        assert!(matches!(
            parse_search(search.as_bytes()),
            Err(SoundcloudError::Json(_))
        ));
    }
}

#[test]
fn error_messages_do_not_leak_details() {
    let err = track_result("not json").unwrap_err();
    assert_eq!(err.to_string(), "SoundCloud lookup failed");
}

fn expanded(webpage_url: &str) -> String {
    format!(r#"{{"_type": "playlist", "webpage_url": "{webpage_url}", "entries": []}}"#)
}

#[test]
fn a_short_link_is_checked_where_it_leads() {
    assert_eq!(
        parse_expanded(expanded("https://soundcloud.com/eldjkb/get-lucky?si=x").as_bytes())
            .unwrap(),
        SoundcloudLink::Track("https://soundcloud.com/eldjkb/get-lucky".to_owned())
    );
    assert_eq!(
        parse_expanded(expanded("https://soundcloud.com/lofi_girl/sets/chill-guitar").as_bytes())
            .unwrap(),
        SoundcloudLink::Set("https://soundcloud.com/lofi_girl/sets/chill-guitar".to_owned())
    );
    for (target, expected) in [
        ("https://soundcloud.com/kbass", LinkError::NotTrackOrSet),
        (
            "https://soundcloud.com/kbass/likes",
            LinkError::NotTrackOrSet,
        ),
        (
            "https://soundcloud.com/user/track/s-AbCd",
            LinkError::Private,
        ),
        ("https://example.com/user/track", LinkError::NotSoundcloud),
    ] {
        let result = parse_expanded(expanded(target).as_bytes());
        assert!(
            matches!(&result, Err(SoundcloudError::Link(err)) if *err == expected),
            "{target}: {result:?}"
        );
    }
    let result = parse_expanded(br#"{"_type": "playlist", "entries": []}"#);
    assert!(
        matches!(result, Err(SoundcloudError::Link(LinkError::NotTrackOrSet))),
        "{result:?}"
    );
}

fn fake_yt_dlp(script: &str) -> (TempDir, PathBuf) {
    super::fake_yt_dlp(&super::logged(script))
}

fn printing(output: &str) -> String {
    format!("cat <<'EOF'\n{output}\nEOF")
}

fn failing_after(output: &str) -> String {
    format!("{}\n{NOT_FOUND}", printing(output))
}

fn answering(cases: &[(&str, &str)]) -> String {
    let cases: String = cases
        .iter()
        .map(|(pattern, script)| format!("*{pattern}*)\n{script}\n;;\n"))
        .collect();
    format!("case \"$*\" in\n{cases}*) exit 1 ;;\nesac")
}

fn ignored(_: Found) {}

async fn resolve_with(
    path: &Path,
    query: QueryType,
    kind: SearchKind,
) -> Result<Found, SoundcloudError> {
    let early: Early<'_> = &ignored;
    resolve(path, &query, kind, LIMIT, Some(early)).await
}

const SEARCH: &str =
    "--ignore-config --no-warnings --flat-playlist --dump-single-json -- scsearch5:get lucky";
const GEO: &str = "echo 'ERROR: [soundcloud] This video is not available from your location due to geo restriction' >&2; exit 1";
const NO_FORMAT: &str = "echo 'ERROR: [soundcloud] 2033868592: Requested format is not available. Use --list-formats for a list of available formats' >&2; exit 1";
const NOT_FOUND: &str = "echo 'ERROR: [soundcloud] x: HTTP Error 404: Not Found' >&2; exit 1";
const DRM: &str = "echo 'ERROR: [soundcloud] 1: This video is DRM protected' >&2; exit 1";

fn drm_warning(id: &str) -> String {
    format!("echo 'WARNING: [soundcloud] {id}: This video is DRM protected' >&2")
}

fn with_formats(targets: &str) -> String {
    format!(
        "--ignore-config --no-warnings --simulate --output-na-placeholder null \
         --print {CHECKED_LINE} -- {targets}"
    )
}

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

fn set_link() -> QueryType {
    QueryType::Link(Url::parse("https://soundcloud.com/lofi_girl/sets/chill-guitar?si=x").unwrap())
}

fn set_details() -> String {
    set_part("1:10")
}

fn set_part(items: &str) -> String {
    format!(
        "--ignore-config --ignore-no-formats-error \
         --extractor-args soundcloud:formats=none --simulate --output-na-placeholder null \
         --print {SET_LINE} --print {TRACK_LINE} --playlist-items {items} \
         -- https://soundcloud.com/lofi_girl/sets/chill-guitar"
    )
}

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

fn drm_error(ids: &[&str]) -> String {
    let lines: String = ids
        .iter()
        .map(|id| format!("echo 'ERROR: [soundcloud] {id}: This video is DRM protected' >&2\n"))
        .collect();
    format!("{lines}exit 1")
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

fn numbered(ids: RangeInclusive<usize>, duration: f64) -> Vec<String> {
    ids.map(|id| track_line(&id.to_string(), &format!("t{id}"), duration))
        .collect()
}

fn numbered_tracks(ids: RangeInclusive<usize>, duration: f64) -> Vec<TrackRef> {
    ids.map(|id| lasting(duration, track(&id.to_string(), &format!("t{id}"))))
        .collect()
}

fn part(ids: RangeInclusive<usize>, duration: f64, count: usize) -> String {
    let mut part = numbered(ids, duration);
    part.push(set_line("Mix", count));
    printing(&lines(&part))
}

async fn resolve_in_parts(
    path: &Path,
    limit: usize,
) -> (Result<Found, SoundcloudError>, Vec<Found>) {
    let parts = Mutex::new(Vec::new());
    let early = |found: Found| parts.lock().unwrap().push(found);
    let early: Early<'_> = &early;
    let limit = NonZeroUsize::new(limit).unwrap();
    let found = resolve(path, &set_link(), SearchKind::Track, limit, Some(early)).await;
    (found, parts.into_inner().unwrap())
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

fn open_stream(path: &Path) -> Box<dyn std::io::Read + Send> {
    match open(path, id("88335161"), &Stopper::new()).unwrap() {
        AudioInput::Stream(reader) => reader,
        AudioInput::File(_) => panic!("expected a stream"),
    }
}

#[test]
fn open_streams_the_track_without_previews_or_the_original() {
    let (dir, path) = fake_yt_dlp("printf audio");
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1);
    assert!(
        runs[0].contains("--format bestaudio[format_id!=download][format_id!*=preview]"),
        "{}",
        runs[0]
    );
    assert!(
        runs[0].ends_with("-- https://api.soundcloud.com/tracks/88335161"),
        "{}",
        runs[0]
    );
}

#[test]
fn a_stream_leaves_no_files_behind() {
    let (dir, path) = fake_yt_dlp(
        r#"pwd > "$d/cwd"; stat -c %a . > "$d/mode"; printf part > ./--Frag1; printf audio"#,
    );
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    assert_eq!(
        fs::read_to_string(dir.path().join("mode")).unwrap().trim(),
        "700"
    );
    let cwd = PathBuf::from(fs::read_to_string(dir.path().join("cwd")).unwrap().trim());
    assert_ne!(cwd, std::env::current_dir().unwrap());
    assert!(!cwd.exists(), "{}", cwd.display());
}

#[test]
fn a_failed_start_is_tried_once_more() {
    let (dir, path) = fake_yt_dlp("exit 1");
    let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(runs(&dir).len(), 2);
}

#[test]
fn known_stream_failures_are_told_and_not_retried() {
    for (script, message) in [
        (
            NO_FORMAT,
            "SoundCloud offers no stream of this track the bot can play",
        ),
        (GEO, "this track is not available in the bot's country"),
        (
            DRM,
            "this track is protected by DRM, the bot cannot play it",
        ),
        (
            "echo 'ERROR: This format is DRM protected, Try selecting another format' >&2; exit 1",
            "this track is protected by DRM, the bot cannot play it",
        ),
    ] {
        let (dir, path) = fake_yt_dlp(script);
        let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(err.to_string(), message);
        assert_eq!(runs(&dir).len(), 1);
    }
}

#[test]
fn missing_yt_dlp_cannot_be_opened() {
    let result = open(Path::new("/nonexistent/yt-dlp"), id("1"), &Stopper::new());
    assert!(matches!(result, Err(SoundcloudError::Spawn(_))));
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

#[test]
#[ignore = "runs yt-dlp and needs the network"]
fn real_open_streams_audio() {
    crate::sources::yt_dlp::use_real_timeouts();
    let mut data = vec![0u8; 4096];
    open_stream(Path::new("yt-dlp"))
        .read_exact(&mut data)
        .unwrap();
}

fn pages_of(found: &Found) -> Vec<Option<String>> {
    found
        .tracks
        .iter()
        .map(|track| track.location.page())
        .collect()
}

#[test]
fn the_lines_ask_for_the_page() {
    assert!(TRACK_LINE.contains(r#""page": %(webpage_url)j"#));
    assert!(CHECKED_LINE.contains(r#""page": %(webpage_url)j"#));
}

#[test]
fn a_track_gives_its_page() {
    let line = r#"{"kind": "checked", "id": "293", "title": "Flickermood", "page": "https://soundcloud.com/forss/flickermood", "formats": ["hls_aac_96k"]}"#;
    let found = track_result(line).unwrap();
    assert_eq!(
        pages_of(&found),
        [Some("https://soundcloud.com/forss/flickermood".to_owned())]
    );
}

#[test]
fn a_page_is_kept_without_its_query() {
    let line = r#"{"kind": "checked", "id": "293", "title": "Flickermood", "page": "https://m.soundcloud.com/forss/flickermood?in=forss/sets/soulhack", "formats": ["hls_aac_96k"]}"#;
    let found = track_result(line).unwrap();
    assert_eq!(
        pages_of(&found),
        [Some("https://soundcloud.com/forss/flickermood".to_owned())]
    );
}

#[test]
fn a_page_that_is_no_track_page_is_left_out_and_the_track_stays() {
    for page in [
        r#""https://soundcloud.com/forss/sets/soulhack""#,
        r#""https://soundcloud.com/forss""#,
        r#""https://soundcloud.com/forss/flick]er""#,
        r#""https://soundcloud.com.evil.example/forss/flickermood""#,
        r#""https://on.soundcloud.com/abc""#,
        r#""not a link""#,
        "null",
    ] {
        let line = format!(
            r#"{{"kind": "checked", "id": "293", "title": "Flickermood", "page": {page}, "formats": ["hls_aac_96k"]}}"#
        );
        let found = track_result(&line).unwrap();
        assert_eq!(pages_of(&found), [None], "{page}");
        assert_eq!(found.tracks[0].title, "Flickermood", "{page}");
    }
}

#[test]
fn the_tracks_of_a_set_give_their_pages() {
    let set = lines(&[
        r#"{"kind": "track", "id": "290", "title": "City Ports", "duration": 180.0, "page": "https://soundcloud.com/forss/city-ports"}"#.to_owned(),
        r#"{"kind": "track", "id": "291", "title": "Soulhack", "duration": 180.0, "page": null}"#.to_owned(),
        set_line("Soulhack", 2),
    ]);
    let found = set_result(&set, "").unwrap();
    assert_eq!(
        pages_of(&found),
        [
            Some("https://soundcloud.com/forss/city-ports".to_owned()),
            None
        ]
    );
}
