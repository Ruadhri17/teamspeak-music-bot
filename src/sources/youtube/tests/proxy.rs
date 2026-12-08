use std::{fs, path::Path};

use super::{LIMIT, PROXY, config, video_script, with_proxy, with_proxy_url};
use crate::{
    config::YoutubeConfig,
    sources::{
        QueryType, SearchKind,
        tests::fake_yt_dlp,
        youtube::{Clients, YoutubeError, resolve_with, yt_dlp_command},
    },
};

#[test]
fn the_proxy_goes_through_the_environment_not_the_arguments() {
    for clients in [Clients::Preferred, Clients::Default] {
        let command = yt_dlp_command(Path::new("yt-dlp"), &with_proxy(), clients).command;
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(name, value)| {
                (
                    name.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect();
        for name in ["all_proxy", "https_proxy", "http_proxy"] {
            assert!(
                envs.contains(&(name.to_owned(), Some(PROXY.to_owned()))),
                "{name}: {envs:?}"
            );
        }
        for name in ["no_proxy", "NO_PROXY"] {
            assert!(envs.contains(&(name.to_owned(), None)), "{name}: {envs:?}");
        }
        assert!(
            command
                .get_args()
                .all(|arg| !arg.to_string_lossy().contains("vpn.example")),
            "{command:?}"
        );
    }
}

#[test]
fn without_a_proxy_the_environment_is_left_alone() {
    let command = yt_dlp_command(Path::new("yt-dlp"), &config(), Clients::Default).command;
    assert_eq!(command.get_envs().count(), 0);
}

#[tokio::test]
async fn yt_dlp_sees_the_proxy() {
    let (dir, path) = fake_yt_dlp(&format!(
        r#"echo "$all_proxy" > "$(dirname "$0")/proxy"
{}"#,
        video_script()
    ));
    let query = QueryType::Phrase("get lucky".to_owned());
    resolve_with(
        &path,
        &with_proxy(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await
    .unwrap();
    let seen = fs::read_to_string(dir.path().join("proxy")).unwrap();
    assert_eq!(seen.trim(), PROXY);
}

#[tokio::test]
async fn a_failed_lookup_keeps_the_password_out_of_its_output() {
    let (_dir, path) = fake_yt_dlp(r#"echo "ERROR: cannot reach $all_proxy" >&2; exit 1"#);
    let query = QueryType::Phrase("get lucky".to_owned());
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
    let YoutubeError::Failed { stderr, .. } = err else {
        panic!("expected a failure: {err:?}");
    };
    assert_eq!(stderr, "ERROR: cannot reach socks5h://vpn.example:1080");
}

fn args(config: &YoutubeConfig) -> Vec<String> {
    yt_dlp_command(Path::new("yt-dlp"), config, Clients::Default)
        .command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn through_a_proxy_yt_dlp_downloads_itself() {
    let socks = args(&with_proxy());
    assert!(
        socks
            .windows(2)
            .any(|pair| pair == ["--downloader", "native"]),
        "{socks:?}"
    );
    assert!(
        socks
            .windows(2)
            .any(|pair| pair == ["--match-filters", "!is_live"]),
        "{socks:?}"
    );
    let http = args(&with_proxy_url("http://127.0.0.1:8080"));
    assert!(
        http.windows(2)
            .any(|pair| pair == ["--downloader", "native"]),
        "{http:?}"
    );
    assert!(!http.iter().any(|arg| arg == "--match-filters"), "{http:?}");
    let direct = args(&config());
    assert!(
        !direct.iter().any(|arg| arg == "--downloader"),
        "{direct:?}"
    );
}
