use std::{num::NonZeroUsize, sync::Mutex};

use super::{fake_yt_dlp, logged, runs};
use crate::{
    config::{Config, SourceKind},
    sources::{Found, Pick, SearchKind, cannot_search, pick, search},
};

#[test]
fn albums_and_playlists_are_searched_only_on_youtube() {
    let lists = "!search finds albums and playlists only on YouTube";
    let nowhere = "!search looks only on YouTube, on SoundCloud and for radio stations";
    let cases = [
        (SourceKind::Youtube, SearchKind::Track, None),
        (SourceKind::Youtube, SearchKind::Album, None),
        (SourceKind::Youtube, SearchKind::Playlist, None),
        (SourceKind::Soundcloud, SearchKind::Track, None),
        (SourceKind::Soundcloud, SearchKind::Album, Some(lists)),
        (SourceKind::Soundcloud, SearchKind::Playlist, Some(lists)),
        (SourceKind::Radio, SearchKind::Track, None),
        (SourceKind::Radio, SearchKind::Album, Some(lists)),
        (SourceKind::Local, SearchKind::Track, Some(nowhere)),
        (SourceKind::Local, SearchKind::Album, Some(nowhere)),
        (SourceKind::Twitch, SearchKind::Playlist, Some(nowhere)),
    ];
    for (source, kind, refusal) in cases {
        assert_eq!(cannot_search(source, kind), refusal, "{source:?} {kind:?}");
    }
}

#[tokio::test]
async fn a_search_for_a_list_outside_youtube_runs_nothing() {
    let (dir, path) = fake_yt_dlp(&logged("exit 1"));
    let mut config = Config::default();
    config.paths.yt_dlp_path = path;
    let result = search(
        &config,
        "x",
        SourceKind::Soundcloud,
        SearchKind::Album,
        NonZeroUsize::MIN,
    )
    .await;
    assert_eq!(
        result,
        Err("!search finds albums and playlists only on YouTube".to_owned())
    );
    assert!(!dir.path().join("runs").exists());
}

#[tokio::test]
async fn a_picked_list_keeps_the_song_limit() {
    let json = r#"{"_type": "playlist", "id": "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "title": "Evening", "entries": [{"id": "5NV6Rdv1a3I", "title": "Get Lucky"}]}"#;
    let (dir, path) = fake_yt_dlp(&logged(&format!("echo '{json}'")));
    let mut config = Config::default();
    config.paths.yt_dlp_path = path;
    config.sources.max_playlist_len = NonZeroUsize::new(7).unwrap();
    let id = "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP".parse().unwrap();
    let found = pick(&config, &Pick::YoutubeList(id), None).await.unwrap();
    assert_eq!(found.playlist.unwrap().title, "Evening");
    let runs = runs(&dir);
    assert!(
        runs[0].ends_with(
            "--playlist-items 1:7 -- https://www.youtube.com/playlist?list=PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP"
        ),
        "{}",
        runs[0]
    );
}

#[tokio::test]
async fn a_picked_long_list_sends_its_first_page_early() {
    let script = r#"for a; do [ "$p" = --playlist-items ] && items=$a; p=$a; done
case $items in
    1:*) id=aaaaaaaaaa1 ;;
    *) id=aaaaaaaaaa2 ;;
esac
printf '{"_type": "playlist", "title": "Evening", "playlist_count": 150, "entries": [{"id": "%s", "title": "x"}]}' "$id""#;
    let (dir, path) = fake_yt_dlp(&logged(script));
    let mut config = Config::default();
    config.paths.yt_dlp_path = path;
    let id = "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP".parse().unwrap();
    let parts = Mutex::new(Vec::new());
    let early = |found: Found| parts.lock().unwrap().push(found);
    let rest = pick(&config, &Pick::YoutubeList(id), Some(&early))
        .await
        .unwrap();
    assert_eq!(parts.into_inner().unwrap().len(), 1);
    assert_eq!(rest.tracks.len(), 1);
    assert_eq!(runs(&dir).len(), 2);
}
