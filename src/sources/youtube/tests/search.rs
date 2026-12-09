use std::{num::NonZeroUsize, path::Path, time::Duration};

use super::{config, search_json};
use crate::sources::{
    Choice, Pick,
    tests::{fake_yt_dlp, logged, runs},
    youtube::{
        YoutubeError,
        output::{Live, parse_choices},
        search,
    },
};

const FIVE: NonZeroUsize = NonZeroUsize::new(5).unwrap();

fn result(id: &str, title: &str, extra: &str) -> String {
    format!(r#"{{"_type": "url", "id": "{id}", "title": "{title}"{extra}}}"#)
}

fn choice(id: &str, name: &str, about: Option<&str>, seconds: Option<u64>) -> Choice {
    Choice {
        name: name.to_owned(),
        about: about.map(str::to_owned),
        duration: seconds.map(Duration::from_secs),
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
    let choices = search(&path, &config(), "get lucky", FIVE).await.unwrap();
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
    let choices = search(Path::new("yt-dlp"), &config(), "daft punk get lucky", FIVE)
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
