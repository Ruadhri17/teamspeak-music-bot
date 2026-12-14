use std::{
    num::NonZeroUsize,
    path::Path,
    time::{Duration, Instant},
};

use super::{config, search_json};
use crate::sources::{
    Choice, Pick, SearchKind,
    tests::{fake_yt_dlp, logged, runs},
    youtube::{
        YoutubeError,
        output::{Live, parse_albums, parse_choices},
        search,
    },
};

const FIVE: NonZeroUsize = NonZeroUsize::new(5).unwrap();
const THREE: NonZeroUsize = NonZeroUsize::new(3).unwrap();

fn result(id: &str, title: &str, extra: &str) -> String {
    format!(r#"{{"_type": "url", "id": "{id}", "title": "{title}"{extra}}}"#)
}

fn choice(id: &str, name: &str, about: Option<&str>, seconds: Option<u64>) -> Choice {
    Choice {
        name: name.to_owned(),
        about: about.map(str::to_owned),
        duration: seconds.map(Duration::from_secs),
        songs: None,
        pick: Pick::Youtube(id.parse().unwrap()),
    }
}

#[test]
fn results_come_with_their_channels_and_lengths() {
    let json = search_json(
        &[
            result(
                "5NV6Rdv1a3I",
                "Get Lucky",
                r#", "channel": "Daft Punk", "duration": 249"#,
            ),
            result(
                "CCHdMIEGaaM",
                "Get Lucky (Video)",
                r#", "channel": " ", "duration": 248.4"#,
            ),
            result(
                "DvE7O3bLQgE",
                "Get Lucky Live",
                r#", "channel": "Radio", "duration": 60, "live_status": "is_live""#,
            ),
        ]
        .join(","),
    );
    assert_eq!(
        parse_choices(json.as_bytes(), Live::Allowed).unwrap(),
        [
            choice("5NV6Rdv1a3I", "Get Lucky", Some("Daft Punk"), Some(249)),
            Choice {
                duration: Some(Duration::from_secs_f64(248.4)),
                ..choice("CCHdMIEGaaM", "Get Lucky (Video)", None, None)
            },
            choice("DvE7O3bLQgE", "Get Lucky Live", Some("Radio"), None),
        ]
    );
}

#[test]
fn streams_that_cannot_play_are_left_out() {
    let json = search_json(
        &[
            result("aaaaaaaaaaa", "Soon", r#", "live_status": "is_upcoming""#),
            result("bbbbbbbbbbb", "Live", r#", "live_status": "is_live""#),
            result("ccccccccccc", "Song", ""),
        ]
        .join(","),
    );
    let names = |live| -> Vec<String> {
        parse_choices(json.as_bytes(), live)
            .unwrap()
            .into_iter()
            .map(|choice| choice.name)
            .collect()
    };
    assert_eq!(names(Live::Allowed), ["Live", "Song"]);
    assert_eq!(names(Live::Refused), ["Song"]);
}

#[test]
fn a_search_of_only_streams_that_cannot_play_tells_why() {
    let json = search_json(&result(
        "aaaaaaaaaaa",
        "Soon",
        r#", "live_status": "is_upcoming""#,
    ));
    assert!(matches!(
        parse_choices(json.as_bytes(), Live::Allowed),
        Err(YoutubeError::Upcoming)
    ));
    assert!(matches!(
        parse_choices(search_json("").as_bytes(), Live::Allowed),
        Err(YoutubeError::NoResults)
    ));
}

#[test]
fn channels_and_playlists_are_not_listed() {
    let json = search_json(
        &[
            result(
                "UCUA1ePKqcK8iwG6wCmT0IOw",
                "Hubert.",
                r#", "ie_key": "YoutubeTab""#,
            ),
            result(
                "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP",
                "Evening",
                r#", "ie_key": "YoutubeTab""#,
            ),
            result("B76FVReTlQI", "zielona noc", r#", "ie_key": "Youtube""#),
        ]
        .join(","),
    );
    assert_eq!(
        parse_choices(json.as_bytes(), Live::Allowed).unwrap(),
        [choice("B76FVReTlQI", "zielona noc", None, None)]
    );
}

#[test]
fn a_result_with_a_bad_id_fails_the_search() {
    let json = search_json(&result("../etc", "x", ""));
    assert!(matches!(
        parse_choices(json.as_bytes(), Live::Allowed),
        Err(YoutubeError::InvalidId(_))
    ));
}

#[tokio::test]
async fn a_search_asks_for_the_count_and_retries_with_default_clients() {
    let json = search_json(&result("5NV6Rdv1a3I", "Get Lucky", ""));
    let script = format!("[ \"$run\" -ge 2 ] || exit 1; cat <<'JSON'\n{json}\nJSON");
    let (dir, path) = fake_yt_dlp(&logged(&script));
    let choices = search(&path, &config(), "get lucky", SearchKind::Track, FIVE)
        .await
        .unwrap();
    assert_eq!(choices.len(), 1);
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(runs[0].contains("youtube:player_client="));
    assert!(runs[1].ends_with("-- ytsearch5:get lucky"), "{}", runs[1]);
    assert!(runs.iter().all(|run| run.contains("--flat-playlist")));
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_search_lists_videos() {
    let choices = search(
        Path::new("yt-dlp"),
        &config(),
        "daft punk get lucky",
        SearchKind::Track,
        FIVE,
    )
    .await
    .unwrap();
    assert!(choices.len() > 1 && choices.len() <= 5, "{choices:?}");
    assert!(choices.iter().all(|choice| !choice.name.is_empty()));
    assert!(
        choices
            .iter()
            .any(|choice| choice.about.is_some() && choice.duration.is_some())
    );
}

const PLAYLISTS: &str = r#"{"_type": "playlist", "id": "chill evening", "entries": [
    {"_type": "url", "id": "RDCLAK5uy_kmPRjHDECIcuVwnKsx2Ng7fyNgFKWNJFs", "title": "Mix"},
    {"_type": "url", "ie_key": "YoutubeTab", "id": "UCUA1ePKqcK8iwG6wCmT0IOw", "title": "Hubert.", "channel": "Hubert."},
    {"_type": "url", "id": "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "title": "Evening", "channel": "Redlist"},
    {"_type": "url", "id": "PLm90DCMQmtlnMhJ0fy-rQ3-k41U8Ywhiq", "title": " ", "channel": "Jim"},
    {"_type": "url", "id": "PLinS5uF49IBqNvkIBlLUg8rYPLOb21Z0U", "title": "Rock", "channel": " "}
]}"#;

const ALBUMS: &str = r#"{"_type": "playlist", "id": "random access memories", "entries": [
    {"_type": "url", "id": "UCNfwT9xv00lNZ7P6J6YhjrQ", "title": null},
    {"_type": "url", "id": "MPREb_K8qWMWVqXGi", "title": null},
    {"_type": "url", "id": "MPREb_OgeEnoHTsCm", "title": null}
]}"#;

fn album(id: &str, title: &str, count: usize, channel: &str) -> String {
    format!(
        r#"{{"_type": "playlist", "id": "{id}", "title": "{title}", "playlist_count": {count}, "entries": [{{"id": "zKSsP2084nU", "title": "Song", "channel": "{channel}"}}]}}"#
    )
}

fn list_choice(id: &str, name: &str, about: Option<&str>, songs: Option<usize>) -> Choice {
    Choice {
        name: name.to_owned(),
        about: about.map(str::to_owned),
        duration: None,
        songs,
        pick: Pick::YoutubeList(id.parse().unwrap()),
    }
}

fn answering(search: &str, albums: &str) -> String {
    logged(&format!(
        r#"case $* in
    *browse/*) cat <<'JSON'
{albums}
JSON
    ;;
    *) cat <<'JSON'
{search}
JSON
    ;;
esac"#
    ))
}

#[tokio::test]
async fn a_playlist_search_lists_the_playlists_with_their_channels_in_one_run() {
    let (dir, path) = fake_yt_dlp(&answering(PLAYLISTS, ""));
    let choices = search(
        &path,
        &config(),
        "chill evening",
        SearchKind::Playlist,
        THREE,
    )
    .await
    .unwrap();
    assert_eq!(
        choices,
        [
            list_choice(
                "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP",
                "Evening",
                Some("Redlist"),
                None
            ),
            list_choice("PLinS5uF49IBqNvkIBlLUg8rYPLOb21Z0U", "Rock", None, None),
        ]
    );
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(
        runs[0].ends_with(
            "--playlist-items 1:3 -- https://www.youtube.com/results?search_query=chill+evening&sp=EgIQAw%3D%3D"
        ),
        "{}",
        runs[0]
    );
}

#[tokio::test]
async fn an_album_search_reads_every_album_it_found_in_a_second_run() {
    let albums = [
        album(
            "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c",
            "Album - Random Access Memories",
            13,
            "Daft Punk",
        ),
        album(
            "OLAK5uy_mvGh6dGw7nItQ4Dz2PSvMWW6Kq4UJn6lY",
            "EP - Memories",
            4,
            "Floormodel - Topic",
        ),
    ]
    .join("\n");
    let (dir, path) = fake_yt_dlp(&answering(ALBUMS, &albums));
    let choices = search(
        &path,
        &config(),
        "random access memories",
        SearchKind::Album,
        THREE,
    )
    .await
    .unwrap();
    assert_eq!(
        choices,
        [
            list_choice(
                "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c",
                "Random Access Memories",
                Some("Daft Punk"),
                Some(13)
            ),
            list_choice(
                "OLAK5uy_mvGh6dGw7nItQ4Dz2PSvMWW6Kq4UJn6lY",
                "Memories",
                Some("Floormodel"),
                Some(4)
            ),
        ]
    );
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(
        runs[0].ends_with(
            "--playlist-items 1:3 -- https://music.youtube.com/search?q=random+access+memories#albums"
        ),
        "{}",
        runs[0]
    );
    assert!(
        runs[1].ends_with(
            "--playlist-items 1:1 -- https://music.youtube.com/browse/MPREb_K8qWMWVqXGi https://music.youtube.com/browse/MPREb_OgeEnoHTsCm"
        ),
        "{}",
        runs[1]
    );
}

#[tokio::test]
async fn an_album_the_second_run_could_not_read_is_left_out() {
    let script = format!(
        r#"case $* in
    *browse/*) echo '{}'; echo null; echo "ERROR: [youtube:tab] MPREb_OgeEnoHTsCm: unavailable" >&2; exit 1 ;;
    *) cat <<'JSON'
{ALBUMS}
JSON
    ;;
esac"#,
        album(
            "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c",
            "Album - Random Access Memories",
            13,
            "Daft Punk"
        )
    );
    let (_dir, path) = fake_yt_dlp(&logged(&script));
    let choices = search(&path, &config(), "ram", SearchKind::Album, FIVE)
        .await
        .unwrap();
    let names: Vec<&str> = choices.iter().map(|choice| choice.name.as_str()).collect();
    assert_eq!(names, ["Random Access Memories"]);
}

#[tokio::test]
async fn an_album_search_that_reads_no_album_is_retried_with_default_clients() {
    let script = format!(
        r#"case $* in
    *browse/*) [ "$run" -ge 4 ] || {{ echo null; echo null; exit 1; }}; echo '{}' ;;
    *) cat <<'JSON'
{ALBUMS}
JSON
    ;;
esac"#,
        album(
            "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c",
            "Album - RAM",
            13,
            "Daft Punk"
        )
    );
    let (dir, path) = fake_yt_dlp(&logged(&script));
    let choices = search(&path, &config(), "ram", SearchKind::Album, FIVE)
        .await
        .unwrap();
    assert_eq!(choices.len(), 1);
    let runs = runs(&dir);
    assert_eq!(runs.len(), 4, "{runs:?}");
    assert!(runs[1].contains("youtube:player_client="), "{}", runs[1]);
    assert!(!runs[3].contains("youtube:player_client="), "{}", runs[3]);
}

#[tokio::test]
async fn an_album_run_that_stalls_keeps_the_albums_read_before() {
    let script = format!(
        r#"case $* in
    *browse/*) echo '{}'; exec sleep 30 ;;
    *) cat <<'JSON'
{ALBUMS}
JSON
    ;;
esac"#,
        album(
            "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c",
            "Album - Random Access Memories",
            13,
            "Daft Punk"
        )
    );
    let (dir, path) = fake_yt_dlp(&logged(&script));
    let started = Instant::now();
    let choices = search(&path, &config(), "ram", SearchKind::Album, FIVE)
        .await
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    let names: Vec<&str> = choices.iter().map(|choice| choice.name.as_str()).collect();
    assert_eq!(names, ["Random Access Memories"]);
    assert_eq!(runs(&dir).len(), 2);
}

#[tokio::test]
async fn an_album_run_that_stalls_before_any_album_times_out() {
    let script = format!(
        r#"case $* in
    *browse/*) echo null; exec sleep 30 ;;
    *) cat <<'JSON'
{ALBUMS}
JSON
    ;;
esac"#
    );
    let (_dir, path) = fake_yt_dlp(&logged(&script));
    let result = search(&path, &config(), "ram", SearchKind::Album, FIVE).await;
    assert!(matches!(result, Err(YoutubeError::Timeout)), "{result:?}");
}

#[tokio::test]
async fn an_album_search_that_lists_no_album_finds_nothing() {
    let only_channels = search_json(r#"{"_type": "url", "id": "UCNfwT9xv00lNZ7P6J6YhjrQ"}"#);
    let (dir, path) = fake_yt_dlp(&answering(&only_channels, ""));
    let result = search(&path, &config(), "ram", SearchKind::Album, FIVE).await;
    assert!(matches!(result, Err(YoutubeError::NoResults)), "{result:?}");
    assert_eq!(runs(&dir).len(), 1);

    let not_albums = [
        album("PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "Album - x", 3, "x"),
        album("OLAK5uy_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", " ", 3, "x"),
    ]
    .join("\n");
    let (dir, path) = fake_yt_dlp(&answering(ALBUMS, &not_albums));
    let result = search(&path, &config(), "ram", SearchKind::Album, FIVE).await;
    assert!(matches!(result, Err(YoutubeError::NoResults)), "{result:?}");
    assert_eq!(runs(&dir).len(), 2);
}

#[tokio::test]
async fn a_list_search_that_finds_nothing_says_so() {
    let empty = search_json("");
    for kind in [SearchKind::Album, SearchKind::Playlist] {
        let (dir, path) = fake_yt_dlp(&answering(&empty, ""));
        let result = search(&path, &config(), "nothing", kind, FIVE).await;
        assert!(matches!(result, Err(YoutubeError::NoResults)), "{result:?}");
        assert_eq!(runs(&dir).len(), 1);
    }
}

#[test]
fn only_album_playlists_with_a_title_are_listed() {
    let lines = [
        album("PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "Album - Not one", 3, "x"),
        album("OLAK5uy_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", " ", 3, "x"),
        "null".to_owned(),
        r#"{"_type": "playlist", "id": "OLAK5uy_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "title": "Single - Bare", "entries": []}"#.to_owned(),
        album("OLAK5uy_ccccccccccccccccccccccccccccccccc", "Album - Blank", 2, " - Topic"),
        String::new(),
    ]
    .join("\n");
    assert_eq!(
        parse_albums(lines.as_bytes()).unwrap(),
        [
            list_choice(
                "OLAK5uy_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "Bare",
                None,
                None
            ),
            list_choice(
                "OLAK5uy_ccccccccccccccccccccccccccccccccc",
                "Blank",
                None,
                Some(2)
            ),
        ]
    );
}

#[test]
fn a_line_that_is_no_album_fails_the_search() {
    assert!(matches!(
        parse_albums(br#"{"id": 1}"#),
        Err(YoutubeError::Json(_))
    ));
}

#[test]
fn an_album_with_a_bad_id_fails_the_search() {
    let line = album("OLAK5uy_../etc", "Album - x", 1, "x");
    assert!(matches!(
        parse_albums(line.as_bytes()),
        Err(YoutubeError::InvalidId(_))
    ));
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_album_search_lists_albums() {
    let choices = search(
        Path::new("yt-dlp"),
        &config(),
        "random access memories",
        SearchKind::Album,
        FIVE,
    )
    .await
    .unwrap();
    assert!(!choices.is_empty() && choices.len() <= 5, "{choices:?}");
    assert!(
        choices
            .iter()
            .all(|choice| choice.songs.is_some() && !choice.name.starts_with("Album - ")),
        "{choices:?}"
    );
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_playlist_search_lists_playlists() {
    let choices = search(
        Path::new("yt-dlp"),
        &config(),
        "chill evening",
        SearchKind::Playlist,
        FIVE,
    )
    .await
    .unwrap();
    assert!(!choices.is_empty() && choices.len() <= 5, "{choices:?}");
    assert!(
        choices.iter().any(|choice| choice.about.is_some()),
        "{choices:?}"
    );
}
