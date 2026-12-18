use std::{num::NonZeroUsize, path::Path, sync::Mutex};

use tempfile::TempDir;
use url::Url;

use super::{BOT_CHECK, config};
use crate::{
    config::YoutubeConfig,
    sources::{
        Found, QueryType, SearchKind,
        tests::{fake_yt_dlp, logged, runs},
        youtube::{YoutubeError, resolve},
    },
};

const MAX: NonZeroUsize = NonZeroUsize::new(500).unwrap();

fn list(count: &str, rest: &str) -> (TempDir, std::path::PathBuf) {
    fake_yt_dlp(&logged(&format!(
        r#"for a; do [ "$p" = --playlist-items ] && items=$a; p=$a; done
entry() {{ printf '{{"_type": "url", "id": "%s", "title": "%s"}}' "$1" "$2"; }}
case $items in
    1:*) printf '{{"_type": "playlist", "id": "PLlong", "title": "Long"{count}, "entries": [%s]}}' "$(entry aaaaaaaaaa1 one)" ;;
    *) {rest} ;;
esac"#
    )))
}

fn rest_with(entries: &str) -> String {
    format!(
        r#"printf '{{"_type": "playlist", "id": "PLlong", "title": "Long", "entries": [%s]}}' "{entries}""#
    )
}

fn second() -> String {
    rest_with(r#"$(entry aaaaaaaaaa2 two)"#)
}

fn link() -> QueryType {
    QueryType::Link(Url::parse("https://www.youtube.com/playlist?list=PLlong").unwrap())
}

fn titles(found: &Found) -> Vec<&str> {
    found
        .tracks
        .iter()
        .map(|track| track.title.as_str())
        .collect()
}

async fn in_parts(
    path: &Path,
    config: &YoutubeConfig,
    max: NonZeroUsize,
) -> (Vec<Found>, Result<Found, YoutubeError>) {
    let parts = Mutex::new(Vec::new());
    let early = |found: Found| parts.lock().unwrap().push(found);
    let result = resolve(path, config, &link(), SearchKind::Track, max, Some(&early)).await;
    (parts.into_inner().unwrap(), result)
}

fn items(dir: &TempDir) -> Vec<String> {
    runs(dir)
        .iter()
        .map(|run| {
            let (_, after) = run.split_once("--playlist-items ").unwrap();
            after.split(' ').next().unwrap().to_owned()
        })
        .collect()
}

#[tokio::test]
async fn a_long_list_sends_its_first_page_before_the_rest_is_read() {
    let (dir, path) = list(r#", "playlist_count": 150"#, &second());
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert_eq!(titles(&parts[0]), ["one"]);
    assert_eq!(parts[0].playlist.as_ref().unwrap().title, "Long");
    assert_eq!(titles(&result.unwrap()), ["two"]);
    assert_eq!(items(&dir), ["1:100", "101:500"]);
}

#[tokio::test]
async fn a_list_of_one_page_is_read_once() {
    let (dir, path) = list(r#", "playlist_count": 100"#, &second());
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert!(parts.is_empty());
    assert_eq!(titles(&result.unwrap()), ["one"]);
    assert_eq!(items(&dir), ["1:100"]);
}

#[tokio::test]
async fn a_list_of_unknown_size_goes_on() {
    let (dir, path) = list("", &second());
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert_eq!(titles(&result.unwrap()), ["two"]);
    assert_eq!(items(&dir), ["1:100", "101:500"]);
}

#[tokio::test]
async fn a_limit_of_one_page_reads_once() {
    let (dir, path) = list(r#", "playlist_count": 150"#, &second());
    let (parts, result) = in_parts(&path, &config(), NonZeroUsize::new(100).unwrap()).await;
    assert!(parts.is_empty());
    assert_eq!(titles(&result.unwrap()), ["one"]);
    assert_eq!(items(&dir), ["1:100"]);
}

#[tokio::test]
async fn without_early_a_list_is_read_at_once() {
    let (dir, path) = list(r#", "playlist_count": 150"#, &second());
    let found = resolve(&path, &config(), &link(), SearchKind::Track, MAX, None)
        .await
        .unwrap();
    assert_eq!(titles(&found), ["one"]);
    assert_eq!(items(&dir), ["1:500"]);
}

#[tokio::test]
async fn a_passing_failure_of_the_rest_is_tried_again() {
    let rest = format!(r#"[ "$run" -ge 3 ] || exit 1; {}"#, second());
    let (dir, path) = list(r#", "playlist_count": 150"#, &rest);
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert_eq!(titles(&result.unwrap()), ["two"]);
    assert_eq!(items(&dir), ["1:100", "101:500", "101:500"]);
}

#[tokio::test]
async fn a_rest_that_fails_twice_ends_the_list_with_its_error() {
    let (dir, path) = list(r#", "playlist_count": 150"#, "exit 1");
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert!(
        matches!(result, Err(YoutubeError::Failed { .. })),
        "{result:?}"
    );
    assert_eq!(items(&dir), ["1:100", "101:500", "101:500"]);
}

#[tokio::test]
async fn a_rest_with_nothing_to_play_ends_the_list_quietly() {
    let (dir, path) = list(r#", "playlist_count": 150"#, &rest_with(""));
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    let rest = result.unwrap();
    assert!(rest.tracks.is_empty());
    assert_eq!(rest.playlist.unwrap().title, "Long");
    assert_eq!(items(&dir), ["1:100", "101:500"]);
}

#[tokio::test]
async fn the_rest_is_read_with_the_clients_of_the_first_part() {
    let first_fails = format!(
        r#"[ "$run" -ge 2 ] || exit 1; {}"#,
        r#"printf '{"_type": "playlist", "id": "PLlong", "title": "Long", "playlist_count": 150, "entries": [{"_type": "url", "id": "aaaaaaaaaa1", "title": "one"}]}'"#
    );
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"case "$*" in *101:500*) {} ;; *) {first_fails} ;; esac"#,
        rest_with(r#"{\"_type\": \"url\", \"id\": \"aaaaaaaaaa2\", \"title\": \"two\"}"#)
    )));
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert_eq!(titles(&result.unwrap()), ["two"]);
    let runs = runs(&dir);
    assert_eq!(runs.len(), 3);
    assert!(runs[0].contains("player_client="), "{runs:?}");
    assert!(!runs[1].contains("player_client="), "{runs:?}");
    assert!(!runs[2].contains("player_client="), "{runs:?}");
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_long_list_comes_in_two_parts() {
    let query = QueryType::Link(
        Url::parse("https://www.youtube.com/playlist?list=PL15B1E77BB5708555").unwrap(),
    );
    let start = std::time::Instant::now();
    let first = Mutex::new(None);
    let early = |found: Found| {
        *first.lock().unwrap() = Some((found.tracks.len(), start.elapsed()));
    };
    let rest = resolve(
        Path::new("yt-dlp"),
        &config(),
        &query,
        SearchKind::Track,
        MAX,
        Some(&early),
    )
    .await
    .unwrap();
    let (first_len, first_at) = first.into_inner().unwrap().unwrap();
    println!(
        "first {first_len} after {first_at:?}, rest {} after {:?}",
        rest.tracks.len(),
        start.elapsed()
    );
    assert!((90..=100).contains(&first_len), "{first_len}");
    assert!(rest.tracks.len() > 300, "{}", rest.tracks.len());
}

#[tokio::test]
async fn the_rest_is_read_with_the_preferred_clients_that_read_the_first_part() {
    let (dir, path) = list(r#", "playlist_count": 150"#, &second());
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert_eq!(titles(&result.unwrap()), ["two"]);
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(runs[1].contains("player_client="), "{runs:?}");
}

#[tokio::test]
async fn a_rest_of_streams_not_started_ends_the_list_quietly() {
    let rest = rest_with(
        r#"{\"_type\": \"url\", \"id\": \"aaaaaaaaaa2\", \"title\": \"soon\", \"live_status\": \"is_upcoming\"}"#,
    );
    let (_dir, path) = list(r#", "playlist_count": 150"#, &rest);
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert!(result.unwrap().tracks.is_empty());
}

#[tokio::test]
async fn a_limit_below_one_page_reads_only_the_limit() {
    let (dir, path) = list(r#", "playlist_count": 150"#, &second());
    let (parts, result) = in_parts(&path, &config(), NonZeroUsize::new(7).unwrap()).await;
    assert!(parts.is_empty());
    assert_eq!(titles(&result.unwrap()), ["one"]);
    assert_eq!(items(&dir), ["1:7"]);
}

#[tokio::test]
async fn a_bot_check_on_the_rest_is_read_again_with_the_defaults() {
    let (dir, path) = list(
        r#", "playlist_count": 150"#,
        &format!(
            r#"case "$*" in *--extractor-args*) {BOT_CHECK} ;; esac; {}"#,
            second()
        ),
    );
    let (parts, result) = in_parts(&path, &config(), MAX).await;
    assert_eq!(parts.len(), 1);
    assert_eq!(titles(&result.unwrap()), ["two"]);
    let runs = runs(&dir);
    assert_eq!(items(&dir), ["1:100", "101:500", "101:500"]);
    assert!(runs[1].contains("--extractor-args"));
    assert!(!runs[2].contains("--extractor-args"));
}

#[tokio::test]
async fn a_bot_check_on_the_rest_with_the_defaults_ends_the_list_and_is_told() {
    let (dir, path) = list(r#", "playlist_count": 150"#, BOT_CHECK);
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config()
    };
    let (parts, result) = in_parts(&path, &config, MAX).await;
    assert_eq!(parts.len(), 1);
    assert!(matches!(result, Err(YoutubeError::BotCheck)), "{result:?}");
    assert_eq!(items(&dir), ["1:100", "101:500"]);
}
