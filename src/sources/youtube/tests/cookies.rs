use std::{
    fs,
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use tempfile::TempDir;

use super::{LIMIT, config, open_config, video_script};
use crate::{
    audio::AudioInput,
    config::YoutubeConfig,
    process::Stopper,
    sources::{
        QueryType, SearchKind,
        tests::{fake_yt_dlp, logged, runs},
        youtube::{Clients, YoutubeError, open_with, resolve, resolve_with, search},
    },
};

const COOKIES: &str = "# Netscape HTTP Cookie File\n";

fn cookie_file(dir: &TempDir, mode: u32) -> PathBuf {
    let path = dir.path().join("youtube-cookies.txt");
    fs::write(&path, COOKIES).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn with_cookies(cookies: &Path) -> YoutubeConfig {
    YoutubeConfig {
        cookies_file: Some(cookies.to_path_buf()),
        ..config()
    }
}

fn reading_cookies(body: &str) -> String {
    logged(&format!(
        r#"c=; p=; for a; do [ "$p" = --cookies ] && c=$a; p=$a; done
if [ -n "$c" ]; then echo "$c" >> "$d/copies"; cat "$c" >> "$d/seen"; echo rewritten > "$c"; fi
{body}"#
    ))
}

fn copies(dir: &TempDir) -> Vec<PathBuf> {
    fs::read_to_string(dir.path().join("copies"))
        .unwrap_or_default()
        .lines()
        .map(PathBuf::from)
        .collect()
}

#[test]
fn cookies_go_only_to_runs_with_the_default_clients() {
    let (dir, path) = fake_yt_dlp(&reading_cookies(
        r#"[ "$run" -ge 3 ] || exit 1; printf audio"#,
    ));
    let cookies = cookie_file(&dir, 0o600);
    open_config(&path, &with_cookies(&cookies))
        .read_to_end(&mut Vec::new())
        .unwrap();

    let runs = runs(&dir);
    assert_eq!(runs.len(), 3);
    assert!(!runs[0].contains("--cookies"));
    assert!(!runs[1].contains("--cookies"));
    assert!(runs[2].contains("--cookies"));
    assert_eq!(
        fs::read_to_string(dir.path().join("seen")).unwrap(),
        COOKIES
    );
}

#[tokio::test]
async fn without_player_clients_the_first_lookup_has_cookies() {
    let (dir, path) = fake_yt_dlp(&reading_cookies(&video_script()));
    let cookies = cookie_file(&dir, 0o600);
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..with_cookies(&cookies)
    };
    let query = QueryType::Phrase("get lucky".to_owned());
    resolve(&path, &config, &query, SearchKind::Track, LIMIT, None)
        .await
        .unwrap();
    assert!(runs(&dir)[0].contains("--cookies"));
}

#[tokio::test]
async fn the_copy_is_removed_after_the_lookup() {
    let (dir, path) = fake_yt_dlp(&reading_cookies(&video_script()));
    let cookies = cookie_file(&dir, 0o600);
    let query = QueryType::Phrase("get lucky".to_owned());
    resolve_with(
        &path,
        &with_cookies(&cookies),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap();

    let copies = copies(&dir);
    assert_eq!(copies.len(), 1);
    assert_ne!(copies[0], cookies);
    assert!(!copies[0].exists());
    assert_eq!(fs::read_to_string(&cookies).unwrap(), COOKIES);
}

#[test]
fn the_copy_is_removed_after_the_stream() {
    let (dir, path) = fake_yt_dlp(&reading_cookies("printf audio"));
    let cookies = cookie_file(&dir, 0o600);
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(mut reader) = open_with(
        &path,
        &with_cookies(&cookies),
        &id,
        Clients::Default,
        None,
        &Stopper::new(),
    )
    .unwrap() else {
        panic!("expected a stream");
    };
    reader.read_to_end(&mut Vec::new()).unwrap();
    drop(reader);

    let copies = copies(&dir);
    assert_eq!(copies.len(), 1);
    assert!(!copies[0].exists());
    assert_eq!(fs::read_to_string(&cookies).unwrap(), COOKIES);
}

#[tokio::test]
async fn an_unprotected_cookie_file_is_left_out() {
    let (dir, path) = fake_yt_dlp(&reading_cookies(&video_script()));
    let cookies = cookie_file(&dir, 0o644);
    let query = QueryType::Phrase("get lucky".to_owned());
    resolve_with(
        &path,
        &with_cookies(&cookies),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap();
    assert!(!runs(&dir)[0].contains("--cookies"));
}

#[tokio::test]
async fn without_a_cookie_file_no_cookies_are_passed() {
    let (dir, path) = fake_yt_dlp(&reading_cookies(&video_script()));
    let query = QueryType::Phrase("get lucky".to_owned());
    resolve_with(
        &path,
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap();
    assert!(!runs(&dir)[0].contains("--cookies"));
}

const AGE_GATE: &str = "echo 'ERROR: [youtube] x: Sign in to confirm your age' >&2; exit 1";

fn age_gated_without_cookies(body: &str) -> (TempDir, PathBuf, YoutubeConfig) {
    let script = format!("if [ -n \"$c\" ]; then\n{body}\nelse {AGE_GATE}; fi");
    let (dir, path) = fake_yt_dlp(&reading_cookies(&script));
    let config = with_cookies(&cookie_file(&dir, 0o600));
    (dir, path, config)
}

fn video_link() -> QueryType {
    QueryType::Link(
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I"
            .parse()
            .unwrap(),
    )
}

fn cookies_only_in_the_second(dir: &TempDir) {
    let runs = runs(dir);
    assert_eq!(runs.len(), 2);
    assert!(!runs[0].contains("--cookies"));
    assert!(runs[1].contains("--cookies"));
}

#[tokio::test]
async fn an_age_gated_lookup_is_retried_with_the_cookies() {
    let (dir, path, config) = age_gated_without_cookies(&video_script());
    resolve(
        &path,
        &config,
        &video_link(),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    cookies_only_in_the_second(&dir);
}

#[tokio::test]
async fn an_age_gated_search_is_retried_with_the_cookies() {
    let (dir, path, config) = age_gated_without_cookies(&video_script());
    search(&path, &config, "x", SearchKind::Track, LIMIT)
        .await
        .unwrap();
    cookies_only_in_the_second(&dir);
}

#[tokio::test]
async fn a_lookup_age_gated_also_with_the_cookies_is_not_retried_again() {
    let (dir, path, config) = age_gated_without_cookies(AGE_GATE);
    let result = resolve(
        &path,
        &config,
        &video_link(),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await;
    assert!(
        matches!(result, Err(YoutubeError::AgeRestricted)),
        "{result:?}"
    );
    cookies_only_in_the_second(&dir);
}

#[test]
fn an_age_gated_stream_is_retried_with_the_cookies() {
    let (dir, path, config) = age_gated_without_cookies("printf audio");
    let mut audio = Vec::new();
    open_config(&path, &config).read_to_end(&mut audio).unwrap();
    assert_eq!(audio, b"audio");
    cookies_only_in_the_second(&dir);
}

#[test]
fn a_stream_age_gated_also_with_the_cookies_ends_after_the_second_attempt() {
    let (dir, path, config) = age_gated_without_cookies(AGE_GATE);
    let err = open_config(&path, &config)
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert_eq!(err.to_string(), "this video is age-restricted");
    cookies_only_in_the_second(&dir);
}

#[test]
fn an_age_gate_on_a_preferred_retry_is_retried_with_the_cookies() {
    let script = format!(
        "[ \"$run\" -ge 2 ] || exit 1\nif [ -n \"$c\" ]; then printf audio; else {AGE_GATE}; fi"
    );
    let (dir, path) = fake_yt_dlp(&reading_cookies(&script));
    let config = with_cookies(&cookie_file(&dir, 0o600));
    let mut audio = Vec::new();
    open_config(&path, &config).read_to_end(&mut audio).unwrap();
    assert_eq!(audio, b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 3);
    assert!(!runs[0].contains("--cookies"));
    assert!(!runs[1].contains("--cookies"));
    assert!(runs[2].contains("--cookies"));
}

#[test]
fn a_single_attempt_with_the_preferred_clients_tells_the_age_gate() {
    let (dir, path, config) = age_gated_without_cookies("printf audio");
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(mut stream) = open_with(
        &path,
        &config,
        &id,
        Clients::Preferred,
        None,
        &Stopper::new(),
    )
    .unwrap() else {
        panic!("expected a stream");
    };
    let err = stream.read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(err.to_string(), "this video is age-restricted");
    assert_eq!(runs(&dir).len(), 1);
}

fn age_gated_with_cookies_first() -> (TempDir, PathBuf, YoutubeConfig) {
    let (dir, path, config) = age_gated_without_cookies(AGE_GATE);
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config
    };
    (dir, path, config)
}

#[tokio::test]
async fn without_player_clients_an_age_gated_lookup_runs_once() {
    let (dir, path, config) = age_gated_with_cookies_first();
    let result = resolve(
        &path,
        &config,
        &video_link(),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await;
    assert!(
        matches!(result, Err(YoutubeError::AgeRestricted)),
        "{result:?}"
    );
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn without_player_clients_an_age_gated_stream_runs_once() {
    let (dir, path, config) = age_gated_with_cookies_first();
    let err = open_config(&path, &config)
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert_eq!(err.to_string(), "this video is age-restricted");
    assert_eq!(runs(&dir).len(), 1);
}
