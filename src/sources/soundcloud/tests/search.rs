use std::{num::NonZeroUsize, path::Path, time::Duration};

use super::{answering, checked, fake_yt_dlp, id, printing, results, track, with_formats};
use crate::sources::{
    Choice, Found, Pick,
    soundcloud::{SoundcloudError, pick, search_choices},
    tests::runs,
};

const FIVE: NonZeroUsize = NonZeroUsize::new(5).unwrap();

fn result(id: &str, extra: &str) -> String {
    format!(r#"{{"_type": "url", "id": "{id}"{extra}}}"#)
}

#[tokio::test]
async fn a_search_lists_its_results_with_their_uploaders() {
    let found = results(&[
        result(
            "22",
            r#", "title": "Get Lucky", "uploader": "DJ KB", "duration": 246.0"#,
        ),
        result("33", r#", "title": "Other", "uploader": " ""#),
        result("44", r#", "title": " ", "uploader": "x""#),
        result("55", ""),
    ]);
    let (dir, path) = fake_yt_dlp(&answering(&[("scsearch", &printing(&found))]));
    let choices = search_choices(&path, "get lucky", FIVE).await.unwrap();
    assert_eq!(
        choices,
        [
            Choice {
                name: "Get Lucky".to_owned(),
                about: Some("DJ KB".to_owned()),
                duration: Some(Duration::from_secs(246)),
                songs: None,
                pick: Pick::Soundcloud(id("22")),
            },
            Choice {
                name: "Other".to_owned(),
                about: None,
                duration: None,
                songs: None,
                pick: Pick::Soundcloud(id("33")),
            },
        ]
    );
    assert_eq!(
        runs(&dir),
        ["--ignore-config --no-warnings --flat-playlist --dump-single-json -- scsearch5:get lucky"]
    );
}

#[tokio::test]
async fn a_search_without_titles_found_nothing() {
    let found = results(&[result("55", "")]);
    let (_dir, path) = fake_yt_dlp(&answering(&[("scsearch", &printing(&found))]));
    assert!(matches!(
        search_choices(&path, "x", FIVE).await,
        Err(SoundcloudError::NoResults)
    ));
}

#[tokio::test]
async fn a_pick_is_read_with_its_formats() {
    let (dir, path) = fake_yt_dlp(&answering(&[(
        "tracks/22",
        &printing(&checked("22", "Get Lucky", &["hls_aac_96k"])),
    )]));
    let found = pick(&path, id("22")).await.unwrap();
    assert_eq!(found, Found::track(track("22", "Get Lucky")));
    assert_eq!(
        runs(&dir),
        [with_formats("https://api.soundcloud.com/tracks/22")]
    );
}

#[tokio::test]
async fn a_pick_of_a_preview_is_refused() {
    let (_dir, path) = fake_yt_dlp(&answering(&[(
        "tracks/22",
        &printing(&checked("22", "Get Lucky", &["hls_mp3_1_0_preview"])),
    )]));
    assert!(matches!(
        pick(&path, id("22")).await,
        Err(SoundcloudError::Preview)
    ));
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_search_lists_tracks() {
    let choices = search_choices(Path::new("yt-dlp"), "daft punk get lucky", FIVE)
        .await
        .unwrap();
    assert!(choices.len() > 1 && choices.len() <= 5, "{choices:?}");
    assert!(
        choices
            .iter()
            .any(|choice| choice.about.is_some() && choice.duration.is_some())
    );
}

#[tokio::test]
async fn a_search_asks_for_as_many_results_as_listed() {
    let found = results(&[result("55", r#", "title": "Get Lucky""#)]);
    let (dir, path) = fake_yt_dlp(&answering(&[("scsearch", &printing(&found))]));
    let three = NonZeroUsize::new(3).unwrap();
    search_choices(&path, "get lucky", three).await.unwrap();
    assert_eq!(
        runs(&dir),
        ["--ignore-config --no-warnings --flat-playlist --dump-single-json -- scsearch3:get lucky"]
    );
}
