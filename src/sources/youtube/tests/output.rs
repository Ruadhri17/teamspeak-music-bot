use std::time::Duration;

use super::{CHANNEL, VIDEO_JSON, entry, lasting, parse_output, search_json, track};
use crate::sources::{Playlist, TrackRef, youtube::YoutubeError, yt_dlp::length};

#[test]
fn video_output_gives_its_track() {
    let found = parse_output(VIDEO_JSON.as_bytes()).unwrap();
    assert_eq!(
        found.tracks,
        [lasting(249, track("5NV6Rdv1a3I", "Daft Punk - Get Lucky"))]
    );
    assert_eq!(found.playlist, None);
}

#[test]
fn every_video_has_its_thumbnail_as_its_picture() {
    let found = parse_output(VIDEO_JSON.as_bytes()).unwrap();
    assert_eq!(
        found.tracks[0]
            .picture
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("https://i.ytimg.com/vi/5NV6Rdv1a3I/mqdefault.jpg")
    );
}

#[test]
fn playlist_output_gives_its_title_and_size() {
    let json = r#"{"_type": "playlist", "id": "PLx", "title": "Popular Music Videos", "playlist_count": 182, "entries": [{"_type": "url", "id": "fOT0BUpITw8", "title": "BELLAKEO"}]}"#;
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().playlist,
        Some(Playlist {
            title: "Popular Music Videos".to_owned(),
            total: Some(182),
        })
    );
}

#[test]
fn playlist_output_without_a_size_or_title_is_accepted() {
    let json = format!(
        r#"{{"_type": "playlist", "entries": [{}]}}"#,
        entry("fOT0BUpITw8", "x")
    );
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().playlist,
        Some(Playlist {
            title: String::new(),
            total: None,
        })
    );
}

#[test]
fn playlist_output_gives_every_entry_in_order() {
    let json = search_json(&format!(
        "{},{},{}",
        entry("5NV6Rdv1a3I", "first"),
        entry("-abc_def-gh", "second"),
        entry("fOT0BUpITw8", "third")
    ));
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().tracks,
        [
            track("5NV6Rdv1a3I", "first"),
            track("-abc_def-gh", "second"),
            track("fOT0BUpITw8", "third"),
        ]
    );
}

#[test]
fn invalid_id_anywhere_in_a_playlist_rejects_it() {
    let json = search_json(&format!(
        "{},{}",
        entry("5NV6Rdv1a3I", "good"),
        entry("../../etc/x", "bad")
    ));
    let result = parse_output(json.as_bytes());
    assert!(
        matches!(result, Err(YoutubeError::InvalidId(_))),
        "{result:?}"
    );
}

#[test]
fn real_playlist_shape_is_understood() {
    let json = r#"{"_type": "playlist", "id": "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI", "title": "Popular Music Videos", "playlist_count": 182, "availability": "public", "entries": [{"_type": "url", "ie_key": "Youtube", "id": "fOT0BUpITw8", "title": "BELLAKEO", "url": "https://www.youtube.com/watch?v=fOT0BUpITw8", "duration": 235, "live_status": null, "availability": null}]}"#;
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().tracks,
        [lasting(235, track("fOT0BUpITw8", "BELLAKEO"))]
    );
}

#[test]
fn empty_search_is_no_results() {
    let result = parse_output(search_json("").as_bytes());
    assert!(matches!(result, Err(YoutubeError::NoResults)), "{result:?}");
}

#[test]
fn title_keeps_unicode_and_escapes() {
    let json = search_json(&entry("5NV6Rdv1a3I", r#"Kult - Arahja \"live\" żółć 🎵"#));
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().tracks[0].title,
        "Kult - Arahja \"live\" żółć 🎵"
    );
}

#[test]
fn invalid_id_in_output_is_rejected() {
    for id in [
        "short",
        "5NV6Rdv1a3I-too-long",
        "5NV6Rdv1a3/",
        "../../etc/x",
    ] {
        let json = search_json(&entry(id, "x"));
        let result = parse_output(json.as_bytes());
        assert!(
            matches!(result, Err(YoutubeError::InvalidId(_))),
            "{id}: {result:?}"
        );
    }
}

#[test]
fn unknown_shapes_are_json_errors() {
    for json in [
        r#"{"_type": "channel", "id": "x", "title": "x"}"#,
        r#"{"id": "5NV6Rdv1a3I", "title": "no type"}"#,
        r#"{"_type": "video", "id": "5NV6Rdv1a3I"}"#,
        r#"{"_type": "playlist", "id": "x"}"#,
        r#"{"_type": "video", "id": 123, "title": "x"}"#,
        r#"{"_type": "video", "id": "5NV6Rdv1a3I", "title""#,
        "",
        "not json",
    ] {
        let result = parse_output(json.as_bytes());
        assert!(
            matches!(result, Err(YoutubeError::Json(_))),
            "{json}: {result:?}"
        );
    }
}

#[test]
fn invalid_utf8_is_a_json_error() {
    let mut json = br#"{"_type": "video", "id": "5NV6Rdv1a3I", "title": ""#.to_vec();
    json.extend_from_slice(&[0xFF, 0xFE]);
    json.extend_from_slice(br#""}"#);
    let result = parse_output(&json);
    assert!(matches!(result, Err(YoutubeError::Json(_))), "{result:?}");
}

#[test]
fn error_messages_do_not_leak_details() {
    let err = parse_output(b"not json").unwrap_err();
    assert_eq!(err.to_string(), "YouTube lookup failed");
}

fn parsed(json: &str) -> TrackRef {
    parse_output(json.as_bytes()).unwrap().tracks.remove(0)
}

#[test]
fn a_music_track_has_its_artist_and_its_name() {
    let track = parsed(
        r#"{"_type": "video", "id": "wd9_QCH8Eq4", "title": "Don't Start Now",
            "track": "Don't Start Now", "artists": ["Dua Lipa"], "channel": "Dua Lipa - Topic"}"#,
    );
    assert_eq!(track.title, "Don't Start Now");
    assert_eq!(track.artist.as_deref(), Some("Dua Lipa"));
    assert_eq!(track.display_name(), "Dua Lipa - Don't Start Now");
}

#[test]
fn several_artists_are_joined() {
    let track = parsed(
        r#"{"_type": "video", "id": "wd9_QCH8Eq4", "title": "Levitating (feat. DaBaby)",
            "track": "Levitating", "artists": ["Dua Lipa", "DaBaby"]}"#,
    );
    assert_eq!(track.display_name(), "Dua Lipa, DaBaby - Levitating");
}

#[test]
fn a_video_without_a_track_keeps_its_title() {
    for json in [
        r#"{"_type": "video", "id": "oygrmJFKYZY", "title": "Dua Lipa - Don't Start Now (Official Music Video)", "channel": "Dua Lipa"}"#,
        r#"{"_type": "video", "id": "oygrmJFKYZY", "title": "Dua Lipa - Don't Start Now (Official Music Video)", "artists": ["Dua Lipa"]}"#,
        r#"{"_type": "video", "id": "oygrmJFKYZY", "title": "Dua Lipa - Don't Start Now (Official Music Video)", "track": "Don't Start Now", "artists": [" "]}"#,
        r#"{"_type": "video", "id": "oygrmJFKYZY", "title": "Dua Lipa - Don't Start Now (Official Music Video)", "track": " ", "artists": ["Dua Lipa"]}"#,
        r#"{"_type": "video", "id": "oygrmJFKYZY", "title": "Dua Lipa - Don't Start Now (Official Music Video)", "track": null, "artists": null, "channel": null}"#,
    ] {
        let track = parsed(json);
        assert_eq!(track.artist, None, "{json}");
        assert_eq!(
            track.display_name(),
            "Dua Lipa - Don't Start Now (Official Music Video)",
            "{json}"
        );
    }
}

#[test]
fn an_album_playlist_title_gives_the_album_name() {
    for (title, name) in [
        ("Album - Discovery", "Discovery"),
        ("EP - Alive 1997", "Alive 1997"),
        ("Single - One More Time", "One More Time"),
        ("Homework", "Homework"),
    ] {
        let json = format!(
            r#"{{"_type": "playlist", "id": "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c", "title": "{title}",
            "entries": [{{"id": "5NV6Rdv1a3I", "title": "Get Lucky"}}]}}"#
        );
        assert_eq!(
            parse_output(json.as_bytes())
                .unwrap()
                .playlist
                .unwrap()
                .title,
            name
        );
    }
}

#[test]
fn a_length_that_is_missing_zero_or_not_a_number_is_none() {
    assert_eq!(length(Some(249.5)), Some(Duration::from_millis(249_500)));
    for seconds in [
        None,
        Some(0.0),
        Some(-1.0),
        Some(f64::NAN),
        Some(f64::INFINITY),
    ] {
        assert_eq!(length(seconds), None, "{seconds:?}");
    }
}

#[test]
fn a_video_without_a_length_has_none() {
    let json = r#"{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Live", "duration": null}"#;
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().tracks,
        [track("5NV6Rdv1a3I", "Live")]
    );
}

#[test]
fn a_live_stream_has_no_length() {
    let json = r#"{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Live", "live_status": "is_live", "duration": 240}"#;
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().tracks,
        [track("5NV6Rdv1a3I", "Live")]
    );
}

const PLAYLIST: &str = r#"{"_type": "url", "ie_key": "YoutubeTab", "id": "PL5D7fjEEs5yfvPS5Lfb6MB_m07CEeqzjP", "title": "Evening"}"#;

#[test]
fn channels_and_playlists_found_by_a_search_are_left_out() {
    let json = search_json(&[CHANNEL, PLAYLIST, &entry("B76FVReTlQI", "zielona noc")].join(","));
    assert_eq!(
        parse_output(json.as_bytes()).unwrap().tracks,
        [track("B76FVReTlQI", "zielona noc")]
    );
}

#[test]
fn a_search_of_only_channels_finds_nothing() {
    let json = search_json(CHANNEL);
    assert!(matches!(
        parse_output(json.as_bytes()),
        Err(YoutubeError::NoResults)
    ));
}
