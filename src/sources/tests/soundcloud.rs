use std::{
    fs,
    io::Read,
    num::NonZeroUsize,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use tempfile::TempDir;
use url::Url;

use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{
        Found, Location, Playlist, QueryType, SearchKind, TrackRef,
        soundcloud::{
            InvalidId, LinkError, SoundcloudError, SoundcloudLink, TrackId, open, parse_details,
            parse_link, parse_search, resolve,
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
        location: Location::Soundcloud(id(id_text)),
        title: title.to_owned(),
        artist: None,
    }
}

fn entry(id: &str, title: &str, duration: f64) -> String {
    format!(r#"{{"_type": "url", "id": "{id}", "title": "{title}", "duration": {duration}}}"#)
}

fn list(title: &str, count: usize, entries: &[String]) -> String {
    format!(
        r#"{{"_type": "playlist", "id": "1", "title": "{title}", "playlist_count": {count}, "entries": [{}]}}"#,
        entries.join(",")
    )
}

#[test]
fn search_gives_the_first_result_that_is_not_a_preview() {
    let json = list(
        "daft punk",
        3,
        &[
            entry("1", "Preview", 30.0),
            entry("2", "Get Lucky", 246.381),
            entry("3", "Other", 200.0),
        ],
    );
    assert_eq!(
        parse_search(json.as_bytes()).unwrap(),
        Found::track(track("2", "Get Lucky"))
    );
}

#[test]
fn search_of_only_previews_is_a_preview() {
    let json = list("x", 1, &[entry("1", "Preview", 30.0)]);
    let result = parse_search(json.as_bytes());
    assert!(
        matches!(result, Err(SoundcloudError::Preview)),
        "{result:?}"
    );
}

#[test]
fn empty_search_is_no_results() {
    let json = list("x", 0, &[]);
    let result = parse_search(json.as_bytes());
    assert!(
        matches!(result, Err(SoundcloudError::NoResults)),
        "{result:?}"
    );
}

#[test]
fn search_result_without_a_length_is_not_a_preview() {
    let json = r#"{"_type": "playlist", "entries": [{"id": "5", "title": "Song"}]}"#;
    assert_eq!(
        parse_search(json.as_bytes()).unwrap(),
        Found::track(track("5", "Song"))
    );
}

#[test]
fn track_details_give_the_track() {
    let json = r#"{"_type": "video", "id": "88335161", "title": "Get Lucky - Daft Punk", "duration": 246.381, "artists": ["Daft Punk"], "formats": []}"#;
    assert_eq!(
        parse_details(json.as_bytes()).unwrap(),
        Found::track(track("88335161", "Get Lucky - Daft Punk"))
    );
}

#[test]
fn a_preview_track_is_refused() {
    let json = r#"{"_type": "video", "id": "1", "title": "NOKIA", "duration": 30.0}"#;
    let result = parse_details(json.as_bytes());
    assert!(
        matches!(result, Err(SoundcloudError::Preview)),
        "{result:?}"
    );
}

#[test]
fn set_details_give_the_tracks_without_previews() {
    let json = format!(
        r#"{{"_type": "playlist", "id": "9", "title": "Chill Guitar", "playlist_count": 55, "entries": [{}, {}, {}]}}"#,
        r#"{"id": "1", "title": "One", "duration": 120.5}"#,
        r#"{"id": "2", "title": "Preview", "duration": 30.0}"#,
        r#"{"id": "3", "title": "Three", "duration": 30.5}"#,
    );
    assert_eq!(
        parse_details(json.as_bytes()).unwrap(),
        Found {
            tracks: vec![track("1", "One"), track("3", "Three")],
            playlist: Some(Playlist {
                title: "Chill Guitar".to_owned(),
                total: Some(55),
            }),
        }
    );
}

#[test]
fn a_set_of_only_previews_is_refused() {
    let json = list(
        "Her Loss",
        16,
        &[entry("1", "A", 30.0), entry("2", "B", 30.0)],
    );
    let result = parse_details(json.as_bytes());
    assert!(
        matches!(result, Err(SoundcloudError::Preview)),
        "{result:?}"
    );
}

#[test]
fn an_empty_set_is_no_results() {
    let json = list("Empty", 0, &[]);
    let result = parse_details(json.as_bytes());
    assert!(
        matches!(result, Err(SoundcloudError::NoResults)),
        "{result:?}"
    );
}

#[test]
fn invalid_id_in_the_output_is_rejected() {
    for bad in ["", "abc", "1; rm -rf /", "-1"] {
        let json = list("x", 1, &[entry(bad, "Song", 100.0)]);
        let result = parse_details(json.as_bytes());
        assert!(
            matches!(result, Err(SoundcloudError::InvalidId(_))),
            "{bad:?}: {result:?}"
        );
    }
}

#[test]
fn unknown_shapes_are_json_errors() {
    for json in [
        "not json",
        r#"{"_type": "url", "id": "1", "title": "x"}"#,
        r#"{"_type": "playlist"}"#,
        r#"{"id": "1", "title": "x"}"#,
    ] {
        let result = parse_details(json.as_bytes());
        assert!(
            matches!(result, Err(SoundcloudError::Json(_))),
            "{json}: {result:?}"
        );
    }
}

#[test]
fn error_messages_do_not_leak_details() {
    let err = parse_details(b"not json").unwrap_err();
    assert_eq!(err.to_string(), "SoundCloud lookup failed");
}

fn fake_yt_dlp(script: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("yt-dlp");
    let source = dir.path().join("yt-dlp.src");
    let logged = format!(
        r#"#!/bin/sh
d="$(dirname "$0")"; echo "$*" >> "$d/runs"
{script}
"#
    );
    fs::write(&source, logged).unwrap();
    let copied = std::process::Command::new("cp")
        .arg(&source)
        .arg(&path)
        .status()
        .unwrap();
    assert!(copied.success());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    (dir, path)
}

fn runs(dir: &TempDir) -> Vec<String> {
    fs::read_to_string(dir.path().join("runs"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn printing(json: &str) -> String {
    format!("cat <<'EOF'\n{json}\nEOF")
}

async fn resolve_with(
    path: &Path,
    query: QueryType,
    kind: SearchKind,
) -> Result<Found, SoundcloudError> {
    resolve(path, &query, kind, LIMIT).await
}

#[tokio::test]
async fn phrase_is_a_quick_search_of_five_results() {
    let json = list("x", 1, &[entry("2", "Get Lucky", 246.0)]);
    let (dir, path) = fake_yt_dlp(&printing(&json));
    let found = resolve_with(
        &path,
        QueryType::Phrase("get lucky".to_owned()),
        SearchKind::Track,
    )
    .await
    .unwrap();
    assert_eq!(found, Found::track(track("2", "Get Lucky")));
    assert_eq!(
        runs(&dir),
        ["--ignore-config --no-warnings --flat-playlist --dump-single-json -- scsearch5:get lucky"]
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

#[tokio::test]
async fn a_link_reads_the_details_without_streams() {
    let json = list(
        "Chill Guitar",
        55,
        &[entry("1", "One", 100.0), entry("2", "Two", 100.0)],
    );
    let (dir, path) = fake_yt_dlp(&printing(&json));
    let url = Url::parse("https://soundcloud.com/lofi_girl/sets/chill-guitar?si=x").unwrap();
    let found = resolve_with(&path, QueryType::Link(url), SearchKind::Album)
        .await
        .unwrap();
    assert_eq!(found.tracks.len(), 2);
    assert_eq!(
        runs(&dir),
        [
            "--ignore-config --no-warnings --dump-single-json --ignore-no-formats-error \
             --extractor-args soundcloud:formats=none --playlist-items 1:100 \
             -- https://soundcloud.com/lofi_girl/sets/chill-guitar"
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

const GEO: &str = "echo 'ERROR: [soundcloud] This video is not available from your location due to geo restriction' >&2; exit 1";
const PREVIEW_ONLY: &str = "echo 'ERROR: [soundcloud] 2033868592: Requested format is not available. Use --list-formats for a list of available formats' >&2; exit 1";

#[tokio::test]
async fn known_lookup_failures_are_told() {
    let (_dir, path) = fake_yt_dlp(GEO);
    let url = Url::parse("https://soundcloud.com/user/track").unwrap();
    let result = resolve_with(&path, QueryType::Link(url), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::GeoBlocked)),
        "{result:?}"
    );

    let (_dir, path) =
        fake_yt_dlp("echo 'ERROR: [soundcloud] x: HTTP Error 404: Not Found' >&2; exit 1");
    let url = Url::parse("https://soundcloud.com/user/track").unwrap();
    let result = resolve_with(&path, QueryType::Link(url), SearchKind::Track).await;
    assert!(
        matches!(result, Err(SoundcloudError::Failed { .. })),
        "{result:?}"
    );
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
    let (dir, path) = fake_yt_dlp(r#"pwd > "$d/cwd"; printf part > ./--Frag1; printf audio"#);
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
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
            PREVIEW_ONLY,
            "only a 30-second preview of this track is available",
        ),
        (GEO, "this track is not available in the bot's country"),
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
    assert!(matches!(found.tracks[0].location, Location::Soundcloud(_)));
    assert!(!found.tracks[0].title.is_empty());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_set_gives_its_tracks() {
    let url = Url::parse("https://soundcloud.com/lofi_girl/sets/chill-guitar").unwrap();
    let found = resolve(
        Path::new("yt-dlp"),
        &QueryType::Link(url),
        SearchKind::Track,
        NonZeroUsize::new(3).unwrap(),
    )
    .await;
    match found {
        Ok(found) => {
            assert_eq!(found.playlist.unwrap().title, "Chill Guitar");
            assert!(found.tracks.iter().all(|track| !track.title.is_empty()));
        }
        Err(err) => assert!(matches!(err, SoundcloudError::Preview), "{err:?}"),
    }
}

#[test]
#[ignore = "runs yt-dlp and needs the network"]
fn real_open_streams_audio() {
    crate::sources::yt_dlp::use_real_start_timeout();
    let mut data = vec![0u8; 4096];
    open_stream(Path::new("yt-dlp"))
        .read_exact(&mut data)
        .unwrap();
}
