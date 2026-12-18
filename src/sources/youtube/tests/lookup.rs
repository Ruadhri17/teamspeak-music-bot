use std::{io::Read, num::NonZeroUsize, path::Path};

use url::Url;

use super::{
    BOT_CHECK, CHANNEL, LIMIT, VIDEO_JSON, config, entry, lasting, open_config, open_stream,
    printing, search_json, track, video_script,
};
use crate::{
    config::YoutubeConfig,
    sources::{
        Found, Location, Playlist, QueryType, SearchKind,
        tests::{fake_yt_dlp, logged, runs},
        youtube::{Clients, YoutubeError, resolve, resolve_with},
    },
};

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_search_finds_a_video() {
    let query = QueryType::Phrase("daft punk get lucky".to_owned());
    let tracks = resolve(
        Path::new("yt-dlp"),
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap()
    .tracks;
    assert_eq!(tracks.len(), 1);
    assert!(matches!(tracks[0].location, Location::Youtube { .. }));
    assert!(!tracks[0].title.is_empty());
    assert!(tracks[0].duration.is_some());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_search_for_an_artist_with_a_channel_finds_a_video() {
    let query = QueryType::Phrase("hubert.".to_owned());
    let found = resolve(
        Path::new("yt-dlp"),
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert_eq!(found.tracks.len(), 1);
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_link_gives_its_video() {
    let url = Url::parse("https://youtu.be/5NV6Rdv1a3I").unwrap();
    let tracks = resolve(
        Path::new("yt-dlp"),
        &config(),
        &QueryType::Link(url),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap()
    .tracks;
    assert_eq!(tracks.len(), 1);
    let Location::Youtube { id, .. } = &tracks[0].location else {
        panic!("expected a video, got {:?}", tracks[0].location);
    };
    assert_eq!(*id, "5NV6Rdv1a3I".parse().unwrap());
    assert!(tracks[0].duration.is_some());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_album_search_gives_the_album_with_its_artist() {
    let query = QueryType::Phrase("daft punk random access memories".to_owned());
    let found = resolve(
        Path::new("yt-dlp"),
        &config(),
        &query,
        SearchKind::Album,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert_eq!(found.playlist.unwrap().title, "Random Access Memories");
    assert_eq!(found.tracks.len(), 13);
    assert_eq!(
        found.tracks[0].display_name(),
        "Daft Punk - Give Life Back to Music"
    );
    assert!(found.tracks.iter().all(|track| track.duration.is_some()));
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_playlist_search_gives_a_playlist() {
    let query = QueryType::Phrase("chill evening".to_owned());
    let found = resolve(
        Path::new("yt-dlp"),
        &config(),
        &query,
        SearchKind::Playlist,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert!(found.playlist.is_some());
    assert!(found.tracks.len() > 1, "{:?}", found.tracks);
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_playlist_search_for_an_artist_with_a_channel_finds_a_playlist() {
    let query = QueryType::Phrase("hubert.".to_owned());
    let found = resolve(
        Path::new("yt-dlp"),
        &config(),
        &query,
        SearchKind::Playlist,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert!(found.playlist.is_some());
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_playlist_gives_its_videos() {
    let url =
        Url::parse("https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI")
            .unwrap();
    let tracks = resolve(
        Path::new("yt-dlp"),
        &config(),
        &QueryType::Link(url),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap()
    .tracks;
    assert!(tracks.len() > 1, "{}", tracks.len());
    assert!(tracks.iter().all(|track| !track.title.is_empty()));
    assert!(tracks.iter().all(|track| track.duration.is_some()));
}

#[tokio::test]
async fn missing_yt_dlp_is_a_spawn_error() {
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve(
        Path::new("/nonexistent/yt-dlp"),
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await;
    assert!(matches!(result, Err(YoutubeError::Spawn(_))), "{result:?}");
}

#[test]
fn several_player_clients_are_joined() {
    let (dir, path) = fake_yt_dlp(&logged("printf x"));
    let clients: YoutubeConfig =
        toml::from_str(r#"player_clients = ["visionos", "tv_samsung"]"#).unwrap();
    let config = YoutubeConfig {
        player_clients: clients.player_clients,
        ..config()
    };
    open_config(&path, &config)
        .read_to_end(&mut Vec::new())
        .unwrap();
    assert!(runs(&dir)[0].contains("youtube:player_client=visionos,tv_samsung"));
}

#[test]
fn empty_player_clients_leave_the_choice_to_yt_dlp() {
    let (dir, path) = fake_yt_dlp(&logged("exit 1"));
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config()
    };
    assert!(
        open_config(&path, &config)
            .read_to_end(&mut Vec::new())
            .is_err()
    );
    let runs = runs(&dir);
    assert_eq!(runs.len(), 3);
    assert!(runs.iter().all(|run| !run.contains("--extractor-args")));
}

#[tokio::test]
async fn failed_lookup_is_retried_with_default_clients() {
    let script = format!(
        r#"[ "$run" -ge 2 ] || exit 1; cat <<'JSON'
{VIDEO_JSON}
JSON"#
    );
    let (dir, path) = fake_yt_dlp(&logged(&script));
    let query = QueryType::Phrase("get lucky".to_owned());
    let tracks = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None)
        .await
        .unwrap()
        .tracks;
    assert_eq!(
        tracks,
        [lasting(249, track("5NV6Rdv1a3I", "Daft Punk - Get Lucky"))]
    );

    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(runs[0].contains("youtube:player_client=visionos"));
    assert!(!runs[1].contains("--extractor-args"));
    assert!(runs[1].ends_with("-- ytsearch5:get lucky"));
}

#[tokio::test]
async fn lookup_without_player_clients_is_not_retried() {
    let (dir, path) = fake_yt_dlp(&logged("exit 1"));
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config()
    };
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve(&path, &config, &query, SearchKind::Track, LIMIT, None).await;
    assert!(
        matches!(result, Err(YoutubeError::Failed { .. })),
        "{result:?}"
    );
    assert_eq!(runs(&dir).len(), 1);
}

#[tokio::test]
async fn bad_output_is_not_retried() {
    let (dir, path) = fake_yt_dlp(&logged("printf 'not json'"));
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None).await;
    assert!(matches!(result, Err(YoutubeError::Json(_))), "{result:?}");
    assert_eq!(runs(&dir).len(), 1);
}

#[tokio::test]
async fn resolve_with_tries_only_once() {
    let (dir, path) = fake_yt_dlp(&logged("exit 1"));
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve_with(
        &path,
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Preferred,
    )
    .await;
    assert!(
        matches!(result, Err(YoutubeError::Failed { .. })),
        "{result:?}"
    );
    assert_eq!(runs(&dir).len(), 1);
}

#[tokio::test]
async fn resolve_with_default_clients_has_no_extractor_args() {
    let (dir, path) = fake_yt_dlp(&logged(&video_script()));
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
    assert!(!runs(&dir)[0].contains("--extractor-args"));
}

fn playlist_script() -> String {
    let json = search_json(&format!(
        "{},{}",
        entry("5NV6Rdv1a3I", "first"),
        entry("-abc_def-gh", "second")
    ));
    printing(&json)
}

#[tokio::test]
async fn phrase_gives_only_the_first_result() {
    let (_dir, path) = fake_yt_dlp(&playlist_script());
    let query = QueryType::Phrase("daft punk".to_owned());
    let found = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None)
        .await
        .unwrap();
    assert_eq!(found.tracks, [track("5NV6Rdv1a3I", "first")]);
    assert_eq!(found.playlist, None);
}

#[tokio::test]
async fn phrase_skips_a_channel_found_first() {
    let json = search_json(
        &[
            CHANNEL,
            &entry("B76FVReTlQI", "zielona noc"),
            &entry("3CdFoARcfVY", "cotton candy"),
        ]
        .join(","),
    );
    let (dir, path) = fake_yt_dlp(&logged(&format!("cat <<'JSON'\n{json}\nJSON")));
    let query = QueryType::Phrase("hubert.".to_owned());
    let found = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None)
        .await
        .unwrap();
    assert_eq!(found.tracks, [track("B76FVReTlQI", "zielona noc")]);
    assert_eq!(found.playlist, None);
    assert!(runs(&dir)[0].ends_with("-- ytsearch5:hubert."));
}

#[tokio::test]
async fn playlist_link_gives_every_video() {
    let (dir, path) = fake_yt_dlp(&logged(&playlist_script()));
    let url =
        Url::parse("https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI")
            .unwrap();
    let found = resolve(
        &path,
        &config(),
        &QueryType::Link(url),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        found.tracks,
        [
            track("5NV6Rdv1a3I", "first"),
            track("-abc_def-gh", "second")
        ]
    );
    assert_eq!(found.playlist.unwrap().title, "daft punk");
    assert!(
        runs(&dir)[0].ends_with(
            "-- https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI"
        )
    );
}

#[tokio::test]
async fn playlist_link_asks_only_for_the_limit() {
    let (dir, path) = fake_yt_dlp(&logged(&playlist_script()));
    let url =
        Url::parse("https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI")
            .unwrap();
    let limit = NonZeroUsize::new(25).unwrap();
    resolve(
        &path,
        &config(),
        &QueryType::Link(url),
        SearchKind::Track,
        limit,
        None,
    )
    .await
    .unwrap();
    assert!(runs(&dir)[0].contains("--playlist-items 1:25 --"));
}

#[tokio::test]
async fn video_link_and_phrase_ask_for_no_limit() {
    let (dir, path) = fake_yt_dlp(&logged(&playlist_script()));
    let url = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I&list=PLxyz").unwrap();
    let found = resolve(
        &path,
        &config(),
        &QueryType::Link(url),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert_eq!(found.playlist, None);
    resolve(
        &path,
        &config(),
        &QueryType::Phrase("x".to_owned()),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert!(
        runs(&dir)
            .iter()
            .all(|run| !run.contains("--playlist-items"))
    );
}

#[tokio::test]
async fn lookup_skips_unavailable_videos() {
    let (dir, path) = fake_yt_dlp(&logged(&playlist_script()));
    let query = QueryType::Phrase("x".to_owned());
    resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None)
        .await
        .unwrap();
    assert!(runs(&dir)[0].contains("--compat-options no-youtube-unavailable-videos"));
}

const AGE_GATE: &str = "echo 'ERROR: [youtube] Tq92D6wQ1mg: Sign in to confirm your age. This video may be inappropriate for some users.' >&2; exit 1";

#[tokio::test]
async fn age_restricted_lookup_is_not_retried() {
    let (dir, path) = fake_yt_dlp(&logged(AGE_GATE));
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None).await;
    assert!(
        matches!(result, Err(YoutubeError::AgeRestricted)),
        "{result:?}"
    );
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn age_restricted_stream_is_not_retried() {
    let (dir, path) = fake_yt_dlp(&logged(AGE_GATE));
    let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(err.to_string(), "this video is age-restricted");
    assert_eq!(runs(&dir).len(), 1);
}

#[tokio::test]
async fn every_age_gate_reason_is_recognised() {
    for reason in [
        "Sign in to confirm your age",
        "This video is age-restricted and YouTube is requiring account age-verification",
        "SIGN IN TO CONFIRM YOUR AGE",
    ] {
        let (_dir, path) = fake_yt_dlp(&format!("echo 'ERROR: {reason}' >&2; exit 1"));
        let query = QueryType::Phrase("x".to_owned());
        let result = resolve_with(
            &path,
            &config(),
            &query,
            SearchKind::Track,
            LIMIT,
            Clients::Default,
        )
        .await;
        assert!(
            matches!(result, Err(YoutubeError::AgeRestricted)),
            "{reason}: {result:?}"
        );
    }
}

#[tokio::test]
async fn other_failures_stay_failed() {
    let (_dir, path) =
        fake_yt_dlp("echo 'ERROR: [youtube] x: This video is unavailable' >&2; exit 1");
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve_with(
        &path,
        &config(),
        &query,
        SearchKind::Track,
        LIMIT,
        Clients::Default,
    )
    .await;
    assert!(
        matches!(result, Err(YoutubeError::Failed { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_bot_checked_lookup_is_retried_with_the_defaults_and_told() {
    let (dir, path) = fake_yt_dlp(&logged(BOT_CHECK));
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve(&path, &config(), &query, SearchKind::Track, LIMIT, None).await;
    assert!(matches!(result, Err(YoutubeError::BotCheck)), "{result:?}");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(runs[0].contains("--extractor-args") && !runs[1].contains("--extractor-args"));
}

#[tokio::test]
async fn without_player_clients_a_bot_checked_lookup_runs_once() {
    let (dir, path) = fake_yt_dlp(&logged(BOT_CHECK));
    let config = YoutubeConfig {
        player_clients: Vec::new(),
        ..config()
    };
    let query = QueryType::Phrase("x".to_owned());
    let result = resolve(&path, &config, &query, SearchKind::Track, LIMIT, None).await;
    assert!(matches!(result, Err(YoutubeError::BotCheck)), "{result:?}");
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn bot_check_message_names_what_helps_and_is_safe_for_the_chat() {
    assert_eq!(
        YoutubeError::BotCheck.to_string(),
        "YouTube asks to sign in to confirm this is not a bot, the admin can set or renew cookies_file, or use a proxy"
    );
}

#[test]
fn age_restricted_message_is_safe_for_the_chat() {
    assert_eq!(
        YoutubeError::AgeRestricted.to_string(),
        "this video is age-restricted"
    );
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_age_restricted_video_is_recognised() {
    let url = Url::parse("https://www.youtube.com/watch?v=Tq92D6wQ1mg").unwrap();
    let result = resolve(
        Path::new("yt-dlp"),
        &config(),
        &QueryType::Link(url),
        SearchKind::Track,
        LIMIT,
        None,
    )
    .await;
    assert!(
        matches!(result, Err(YoutubeError::AgeRestricted)),
        "{result:?}"
    );
}

const ALBUM_SEARCH_JSON: &str = r#"{"_type": "playlist", "id": "random access memories", "entries": [
    {"_type": "url", "id": "UCNfwT9xv00lNZ7P6J6YhjrQ", "title": null},
    {"_type": "url", "id": "MPREb_K8q/WMWVqXGi", "title": null},
    {"_type": "url", "id": "MPREb_K8qWMWVqXGi", "title": null}
]}"#;

const ALBUM_JSON: &str = r#"{"_type": "playlist", "id": "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c",
    "title": "Album - Random Access Memories", "playlist_count": 13, "entries": [
    {"id": "zKSsP2084nU", "title": "Give Life Back to Music", "channel": "Daft Punk"},
    {"id": "_vOcbrUsmjM", "title": "The Game of Love", "channel": " "}
]}"#;

const PLAYLIST_SEARCH_JSON: &str = r#"{"_type": "playlist", "id": "chill evening", "entries": [
    {"_type": "url", "ie_key": "YoutubeTab", "id": "UCUA1ePKqcK8iwG6wCmT0IOw", "title": "Hubert."},
    {"_type": "url", "id": "RDCLAK5uy_kmPRjHDECIcuVwnKsx2Ng7fyNgFKWNJFs", "title": "Mix"},
    {"_type": "url", "id": "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "title": "Evening"}
]}"#;

const PLAYLIST_JSON: &str = r#"{"_type": "playlist", "id": "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP",
    "title": "Album - Evening Chill", "playlist_count": 40, "entries": [
    {"id": "5NV6Rdv1a3I", "title": "Get Lucky", "channel": "Daft Punk"}
]}"#;

fn answering(search: &str, list: &str) -> String {
    logged(&format!(
        r#"for arg; do target=$arg; done
case $target in
    *search*|*results*) cat <<'JSON'
{search}
JSON
    ;;
    *) cat <<'JSON'
{list}
JSON
    ;;
esac"#
    ))
}

async fn search(path: &Path, phrase: &str, kind: SearchKind) -> Result<Found, YoutubeError> {
    let query = QueryType::Phrase(phrase.to_owned());
    resolve(path, &config(), &query, kind, LIMIT, None).await
}

#[tokio::test]
async fn an_album_search_opens_the_first_album_found() {
    let (dir, path) = fake_yt_dlp(&answering(ALBUM_SEARCH_JSON, ALBUM_JSON));
    let found = search(&path, "random access memories", SearchKind::Album)
        .await
        .unwrap();
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(
        runs[0].contains(
            "--playlist-items 1:5 -- https://music.youtube.com/search?q=random+access+memories#albums"
        ),
        "{}",
        runs[0]
    );
    assert!(
        runs[1].contains(
            "--playlist-items 1:100 -- https://music.youtube.com/browse/MPREb_K8qWMWVqXGi"
        ),
        "{}",
        runs[1]
    );
    assert_eq!(
        found.playlist,
        Some(Playlist {
            title: "Random Access Memories".to_owned(),
            total: Some(13),
        })
    );
    let names: Vec<String> = found
        .tracks
        .iter()
        .map(|track| track.display_name().into_owned())
        .collect();
    assert_eq!(
        names,
        ["Daft Punk - Give Life Back to Music", "The Game of Love"]
    );
}

#[tokio::test]
async fn a_playlist_search_skips_channels_and_mixes() {
    let (dir, path) = fake_yt_dlp(&answering(PLAYLIST_SEARCH_JSON, PLAYLIST_JSON));
    let found = search(&path, "chill evening", SearchKind::Playlist)
        .await
        .unwrap();
    let runs = runs(&dir);
    assert!(
        runs[0].contains(
            "-- https://www.youtube.com/results?search_query=chill+evening&sp=EgIQAw%3D%3D"
        ),
        "{}",
        runs[0]
    );
    assert!(
        runs[1].ends_with(
            "-- https://www.youtube.com/playlist?list=PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP"
        ),
        "{}",
        runs[1]
    );
    assert_eq!(found.playlist.unwrap().title, "Album - Evening Chill");
    assert_eq!(found.tracks, [track("5NV6Rdv1a3I", "Get Lucky")]);
}

#[tokio::test]
async fn a_search_without_a_usable_result_finds_nothing() {
    for (json, kind) in [
        (r#"{"_type": "playlist", "entries": []}"#, SearchKind::Album),
        (PLAYLIST_SEARCH_JSON, SearchKind::Album),
        (
            r#"{"_type": "playlist", "entries": [{"id": "RDCLAK5uy_kmPRjHDECIcuVwnKsx2Ng7fyNgFKWNJFs"}, {"id": "PL/x"}]}"#,
            SearchKind::Playlist,
        ),
    ] {
        let (dir, path) = fake_yt_dlp(&answering(json, ALBUM_JSON));
        let result = search(&path, "x", kind).await;
        assert!(matches!(result, Err(YoutubeError::NoResults)), "{result:?}");
        assert_eq!(runs(&dir).len(), 1);
    }
}

#[tokio::test]
async fn a_link_ignores_the_search_kind() {
    let (dir, path) = fake_yt_dlp(&answering(ALBUM_SEARCH_JSON, PLAYLIST_JSON));
    let url =
        Url::parse("https://www.youtube.com/playlist?list=PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP")
            .unwrap();
    let found = resolve(
        &path,
        &config(),
        &QueryType::Link(url),
        SearchKind::Album,
        LIMIT,
        None,
    )
    .await
    .unwrap();
    assert_eq!(runs(&dir).len(), 1);
    assert_eq!(found.tracks.len(), 1);
}
