use std::{
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

use url::Url;

use super::{BOT_CHECK, LIMIT, config, printing};
use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
    sources::{
        Location, QueryType, SearchKind,
        tests::{fake_yt_dlp, logged, runs},
        youtube::{Prefetched, YoutubeError, open, resolve},
    },
};

const VIDEO_WITH_FORMATS: &str = r#"{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Get Lucky", "duration": 249, "live_status": "not_live", "formats": [{"format_id": "251", "url": "https://media.example/signed"}], "automatic_captions": {"en": [{"url": "https://captions.example"}]}, "thumbnails": [{"url": "https://pictures.example"}]}"#;

const LIVE_WITH_FORMATS: &str = r#"{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Radio", "live_status": "is_live", "formats": [{"format_id": "91", "url": "https://media.example/live"}]}"#;

fn link() -> QueryType {
    QueryType::Link(Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap())
}

async fn prefetched_of(
    yt_dlp: &Path,
    config: &YoutubeConfig,
    query: &QueryType,
) -> Option<Prefetched> {
    let found = resolve(yt_dlp, config, query, SearchKind::Track, LIMIT, None)
        .await
        .unwrap();
    let Location::Youtube { prefetched, .. } = found.tracks.into_iter().next().unwrap().location
    else {
        panic!("expected a video");
    };
    prefetched
}

async fn prefetched() -> Prefetched {
    let (_dir, path) = fake_yt_dlp(&printing(VIDEO_WITH_FORMATS));
    prefetched_of(&path, &config(), &link()).await.unwrap()
}

#[tokio::test]
async fn a_video_link_keeps_its_formats_without_the_captions() {
    let json = prefetched().await.json().to_owned();
    assert!(json.contains("https://media.example/signed"), "{json}");
    assert!(!json.contains("automatic_captions"), "{json}");
    assert!(!json.contains("thumbnails"), "{json}");
}

#[tokio::test]
async fn a_phrase_keeps_no_formats() {
    let search = format!(r#"{{"_type": "playlist", "entries": [{VIDEO_WITH_FORMATS}]}}"#);
    let (_dir, path) = fake_yt_dlp(&printing(&search));
    let query = QueryType::Phrase("get lucky".to_owned());
    assert!(prefetched_of(&path, &config(), &query).await.is_none());
}

#[tokio::test]
async fn a_lookup_with_the_default_clients_keeps_no_formats() {
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        "[ \"$run\" -ge 2 ] || exit 1\n{}",
        printing(VIDEO_WITH_FORMATS)
    )));
    assert!(prefetched_of(&path, &config(), &link()).await.is_none());
    assert_eq!(runs(&dir).len(), 2);
}

#[tokio::test]
async fn without_player_clients_no_formats_are_kept() {
    let (_dir, path) = fake_yt_dlp(&printing(VIDEO_WITH_FORMATS));
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config()
    };
    assert!(prefetched_of(&path, &config, &link()).await.is_none());
}

#[tokio::test]
async fn a_live_stream_keeps_no_formats() {
    let (_dir, path) = fake_yt_dlp(&printing(LIVE_WITH_FORMATS));
    assert!(prefetched_of(&path, &config(), &link()).await.is_none());
}

#[tokio::test]
async fn the_formats_never_show_in_debug() {
    let shown = format!("{:?}", prefetched().await);
    assert!(!shown.contains("media.example"), "{shown}");
}

const STREAM: &str = r#"case "$*" in *--load-info-json*) cat > "$d/stdin";; esac"#;

fn stream(yt_dlp: &Path, prefetched: &Prefetched) -> Vec<u8> {
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(mut reader) =
        open(yt_dlp, &config(), &id, Some(prefetched), &Stopper::new()).unwrap()
    else {
        panic!("expected a stream");
    };
    let mut audio = Vec::new();
    reader.read_to_end(&mut audio).unwrap();
    audio
}

#[tokio::test]
async fn the_stream_starts_from_the_lookup() {
    let prefetched = prefetched().await;
    let (dir, path) = fake_yt_dlp(&logged(&format!("{STREAM}; printf audio")));
    assert_eq!(stream(&path, &prefetched), b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1);
    assert!(runs[0].contains("--load-info-json -"), "{runs:?}");
    assert!(!runs[0].contains("watch?v="), "{runs:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("stdin")).unwrap(),
        prefetched.json()
    );
}

#[tokio::test]
async fn an_old_lookup_is_not_used() {
    let prefetched = prefetched().await.expired();
    let (dir, path) = fake_yt_dlp(&logged(&format!("{STREAM}; printf audio")));
    assert_eq!(stream(&path, &prefetched), b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1);
    assert!(!runs[0].contains("--load-info-json"), "{runs:?}");
    assert!(runs[0].contains("watch?v=5NV6Rdv1a3I"), "{runs:?}");
}

#[tokio::test]
async fn after_a_reload_to_no_player_clients_the_lookup_is_not_used() {
    let prefetched = prefetched().await;
    let (dir, path) = fake_yt_dlp(&logged(&format!("{STREAM}; printf audio")));
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config()
    };
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(mut reader) =
        open(&path, &config, &id, Some(&prefetched), &Stopper::new()).unwrap()
    else {
        panic!("expected a stream");
    };
    reader.read_to_end(&mut Vec::new()).unwrap();
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1);
    assert!(!runs[0].contains("--load-info-json"), "{runs:?}");
}

#[tokio::test]
async fn a_start_from_the_lookup_comes_before_the_three_attempts() {
    let prefetched = prefetched().await;
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"{STREAM}; [ "$run" -ge 4 ] || exit 1; printf audio"#
    )));
    assert_eq!(stream(&path, &prefetched), b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 4);
    assert!(runs[0].contains("--load-info-json -"), "{runs:?}");
    assert!(runs[1].contains("player_client=visionos"), "{runs:?}");
    assert!(runs[2].contains("player_client=visionos"), "{runs:?}");
    assert!(!runs[3].contains("--extractor-args"), "{runs:?}");
    assert!(!runs[3].contains("--load-info-json"), "{runs:?}");
}

#[tokio::test]
async fn a_start_from_the_lookup_that_fails_asks_youtube_again() {
    let prefetched = prefetched().await;
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"{STREAM}; [ "$run" -ge 2 ] || exit 1; printf audio"#
    )));
    assert_eq!(stream(&path, &prefetched), b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(!runs[1].contains("--load-info-json"), "{runs:?}");
    assert!(runs[1].contains("player_client=visionos"), "{runs:?}");
    assert!(runs[1].contains("watch?v=5NV6Rdv1a3I"), "{runs:?}");
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_stream_starts_from_the_lookup() {
    crate::sources::yt_dlp::use_real_timeouts();
    let prefetched = prefetched_of(Path::new("yt-dlp"), &config(), &link())
        .await
        .unwrap();
    let (dir, path) = fake_yt_dlp(&logged(r#"exec yt-dlp "$@""#));
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(reader) =
        open(&path, &config(), &id, Some(&prefetched), &Stopper::new()).unwrap()
    else {
        panic!("expected a stream");
    };
    let mut audio = Vec::new();
    reader.take(64 * 1024).read_to_end(&mut audio).unwrap();
    assert_eq!(audio.len(), 64 * 1024);
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(runs[0].contains("--load-info-json -"), "{runs:?}");
}

#[tokio::test]
async fn a_playlist_link_keeps_no_formats() {
    let playlist = format!(
        r#"{{"_type": "playlist", "id": "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "title": "Evening", "entries": [{VIDEO_WITH_FORMATS}]}}"#
    );
    let (_dir, path) = fake_yt_dlp(&printing(&playlist));
    let query = QueryType::Link(
        Url::parse("https://www.youtube.com/playlist?list=PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP")
            .unwrap(),
    );
    assert!(prefetched_of(&path, &config(), &query).await.is_none());
}

#[tokio::test]
async fn everything_the_stream_does_not_need_is_left_out() {
    let unneeded = [
        "automatic_captions",
        "subtitles",
        "thumbnails",
        "requested_downloads",
        "requested_formats",
        "description",
        "chapters",
        "tags",
        "heatmap",
    ];
    let fields: String = unneeded
        .iter()
        .map(|key| format!(r#""{key}": "left out", "#))
        .collect();
    let video = VIDEO_WITH_FORMATS.replacen('{', &format!("{{{fields}"), 1);
    let (_dir, path) = fake_yt_dlp(&printing(&video));
    let json = prefetched_of(&path, &config(), &link())
        .await
        .unwrap()
        .json()
        .to_owned();
    assert!(json.contains("https://media.example/signed"), "{json}");
    for key in unneeded {
        assert!(!json.contains(&format!(r#""{key}""#)), "{key} in {json}");
    }
}

async fn large_prefetched() -> Prefetched {
    let padding = "x".repeat(256 * 1024);
    let video = VIDEO_WITH_FORMATS.replacen('{', &format!(r#"{{"padding": "{padding}", "#), 1);
    let (_dir, path) = fake_yt_dlp(&printing(&video));
    prefetched_of(&path, &config(), &link()).await.unwrap()
}

#[tokio::test]
async fn a_lookup_larger_than_the_pipe_reaches_yt_dlp_whole() {
    let prefetched = large_prefetched().await;
    let (dir, path) = fake_yt_dlp(&logged(&format!("{STREAM}; printf audio")));
    assert_eq!(stream(&path, &prefetched), b"audio");
    assert_eq!(
        fs::read_to_string(dir.path().join("stdin")).unwrap(),
        prefetched.json()
    );
}

#[tokio::test]
async fn a_yt_dlp_that_has_not_read_the_lookup_yet_does_not_hold_up_the_start() {
    let prefetched = large_prefetched().await;
    let (_dir, path) = fake_yt_dlp("printf audio; exec sleep 10");
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let start = Instant::now();
    let AudioInput::Stream(mut reader) =
        open(&path, &config(), &id, Some(&prefetched), &Stopper::new()).unwrap()
    else {
        panic!("expected a stream");
    };
    let mut audio = [0; 5];
    reader.read_exact(&mut audio).unwrap();
    assert_eq!(&audio, b"audio");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn a_video_without_formats_keeps_none() {
    let (_dir, path) = fake_yt_dlp(&printing(
        r#"{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Get Lucky", "duration": 249, "formats": []}"#,
    ));
    assert!(prefetched_of(&path, &config(), &link()).await.is_none());
}

#[tokio::test]
async fn a_bot_check_after_a_start_from_the_lookup_is_told_on_the_fourth_attempt() {
    let prefetched = prefetched().await;
    let (dir, path) = fake_yt_dlp(&logged(&format!("{STREAM}; {BOT_CHECK}")));
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(mut reader) =
        open(&path, &config(), &id, Some(&prefetched), &Stopper::new()).unwrap()
    else {
        panic!("expected a stream");
    };
    let err = reader.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(err.to_string(), YoutubeError::BotCheck.to_string());
    assert_eq!(runs(&dir).len(), 4);
}
