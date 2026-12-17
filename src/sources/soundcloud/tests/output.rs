use super::{checked, expanded, lasting, lines, set_line, track, track_line};
use crate::sources::{
    Found, Playlist,
    soundcloud::{
        SoundcloudError,
        link::{LinkError, SoundcloudLink},
        output::{
            CHECKED_LINE, TRACK_LINE, parse_expanded, parse_first_playable, parse_set, parse_track,
        },
    },
};

fn track_result(output: &str) -> Result<Found, SoundcloudError> {
    parse_track(output.as_bytes())
}

fn set_result(set: &str, checks: &str) -> Result<Found, SoundcloudError> {
    parse_set(set.as_bytes(), "")?.finish(checks.as_bytes())
}

fn search_result(output: &[String]) -> Result<Found, SoundcloudError> {
    parse_first_playable(lines(output).as_bytes())
}

#[test]
fn a_search_gives_its_first_result_with_a_stream() {
    let found = search_result(&[
        checked("1", "Preview", &["hls_mp3_1_0_preview"]),
        checked("2", "Get Lucky", &["hls_aac_96k"]),
        checked("3", "Other", &["hls_aac_96k"]),
    ]);
    assert_eq!(found.unwrap(), Found::track(track("2", "Get Lucky")));
}

#[test]
fn a_search_with_no_stream_gives_the_refusal_of_its_first_result() {
    let found = search_result(&[
        checked("1", "Original only", &["download"]),
        checked("2", "Preview", &["hls_mp3_1_0_preview"]),
    ]);
    assert!(matches!(found, Err(SoundcloudError::NoStream)), "{found:?}");
}

#[test]
fn a_search_line_with_an_invalid_id_is_an_error_not_a_refusal() {
    let found = search_result(&[
        checked("1", "Preview", &["hls_mp3_1_0_preview"]),
        checked("abc", "Get Lucky", &["hls_aac_96k"]),
        checked("3", "Other", &["hls_aac_96k"]),
    ]);
    assert!(
        matches!(found, Err(SoundcloudError::InvalidId(_))),
        "{found:?}"
    );
}

#[test]
fn a_search_without_lines_is_no_results() {
    let found = search_result(&[]);
    assert!(
        matches!(found, Err(SoundcloudError::NoResults)),
        "{found:?}"
    );
}

#[test]
fn a_track_with_a_stream_is_playable_whatever_its_length() {
    for formats in [
        &["hls_aac_96k"][..],
        &["hls_aac_160k", "hls_mp3_1_0_preview"],
        &["download", "http_mp3_128"],
    ] {
        assert_eq!(
            track_result(&checked("5", "Jingle", formats)).unwrap(),
            Found::track(track("5", "Jingle")),
            "{formats:?}"
        );
    }
}

#[test]
fn a_track_of_only_previews_is_a_preview() {
    for formats in [
        &["hls_mp3_1_0_preview", "http_mp3_1_0_preview"][..],
        &["download", "hls_aac_160k_preview"],
    ] {
        let result = track_result(&checked("1", "Anti-Hero", formats));
        assert!(
            matches!(result, Err(SoundcloudError::Preview)),
            "{formats:?}: {result:?}"
        );
    }
}

#[test]
fn a_track_without_a_stream_is_refused() {
    for formats in [&["download"][..], &[]] {
        let result = track_result(&checked("1", "Original", formats));
        assert!(
            matches!(result, Err(SoundcloudError::NoStream)),
            "{formats:?}: {result:?}"
        );
    }
    let line = r#"{"kind": "checked", "id": "1", "title": "No formats", "formats": null}"#;
    assert!(matches!(track_result(line), Err(SoundcloudError::NoStream)));
}

#[test]
fn a_track_the_warnings_call_drm_protected_is_doubtful() {
    let set = lines(&[
        track_line("1", "One", 200.0),
        track_line("2", "Two", 200.0),
        set_line("Label EP", 2),
    ]);
    let warnings = "WARNING: [soundcloud] 2: This video is DRM protected";
    assert_eq!(
        parse_set(set.as_bytes(), warnings).unwrap().doubtful(),
        ["https://api.soundcloud.com/tracks/2"]
    );
    assert!(parse_set(set.as_bytes(), "").unwrap().doubtful().is_empty());
}

#[test]
fn only_tracks_of_the_length_of_a_preview_are_doubtful() {
    let set = lines(&[
        track_line("1", "One", 120.5),
        track_line("2", "Maybe", 30.0),
        track_line("3", "Short", 29.999),
        track_line("4", "Long", 30.001),
        r#"{"kind": "track", "id": "5", "title": "Unknown", "duration": null}"#.to_owned(),
        set_line("Mix", 5),
    ]);
    assert_eq!(
        parse_set(set.as_bytes(), "").unwrap().doubtful(),
        ["https://api.soundcloud.com/tracks/2"]
    );
}

#[test]
fn a_set_keeps_its_order_without_the_tracks_it_cannot_play() {
    let set = lines(&[
        track_line("1", "One", 120.5),
        track_line("2", "Jingle", 30.0),
        track_line("3", "Preview", 30.0),
        track_line("4", "Unread", 30.0),
        track_line("5", "Five", 30.5),
        set_line("Chill Guitar", 55),
    ]);
    let checks = lines(&[
        checked("3", "Preview", &["hls_mp3_1_0_preview"]),
        checked("2", "Jingle", &["hls_aac_96k"]),
    ]);
    assert_eq!(
        set_result(&set, &checks).unwrap(),
        Found {
            tracks: vec![
                lasting(120.5, track("1", "One")),
                lasting(30.0, track("2", "Jingle")),
                lasting(30.5, track("5", "Five"))
            ],
            playlist: Some(Playlist {
                title: "Chill Guitar".to_owned(),
                total: Some(55),
            }),
        }
    );
}

#[test]
fn a_set_without_its_own_line_keeps_its_tracks() {
    let set = track_line("1", "One", 120.5);
    assert_eq!(
        set_result(&set, "").unwrap(),
        Found {
            tracks: vec![lasting(120.5, track("1", "One"))],
            playlist: Some(Playlist {
                title: String::new(),
                total: None,
            }),
        }
    );
}

#[test]
fn a_set_of_only_previews_is_refused() {
    let set = lines(&[
        track_line("1", "A", 30.0),
        track_line("2", "B", 30.0),
        set_line("Her Loss", 16),
    ]);
    let checks = lines(&[
        checked("1", "A", &["hls_mp3_1_0_preview"]),
        checked("2", "B", &["hls_mp3_1_0_preview"]),
    ]);
    let result = set_result(&set, &checks);
    assert!(
        matches!(result, Err(SoundcloudError::Preview)),
        "{result:?}"
    );
}

#[test]
fn a_set_with_nothing_to_play_is_no_results() {
    for set in [
        set_line("Empty", 0),
        String::new(),
        lines(&[track_line("1", "A", 30.0), set_line("Unread", 1)]),
    ] {
        let result = set_result(&set, "");
        assert!(
            matches!(result, Err(SoundcloudError::NoResults)),
            "{set}: {result:?}"
        );
    }
}

#[test]
fn invalid_id_in_the_output_is_rejected() {
    for bad in ["", "abc", "1; rm -rf /", "-1"] {
        let set = set_result(&track_line(bad, "Song", 100.0), "");
        let track = track_result(&checked(bad, "Song", &["hls_aac_96k"]));
        for result in [set, track] {
            assert!(
                matches!(result, Err(SoundcloudError::InvalidId(_))),
                "{bad:?}: {result:?}"
            );
        }
        let search = search_result(&[checked(bad, "Song", &["hls_aac_96k"])]);
        assert!(
            matches!(search, Err(SoundcloudError::InvalidId(_))),
            "{bad:?}: {search:?}"
        );
    }
}

#[test]
fn unknown_shapes_are_json_errors() {
    for output in [
        "not json",
        "NA",
        r#"{"kind": "video", "id": "1", "title": "x"}"#,
        r#"{"kind": "track", "id": "1"}"#,
        r#"{"id": "1", "title": "x"}"#,
    ] {
        let track = track_result(output);
        let set = parse_set(output.as_bytes(), "").map(|_| ());
        assert!(
            matches!(track, Err(SoundcloudError::Json(_))),
            "{output}: {track:?}"
        );
        assert!(matches!(set, Err(SoundcloudError::Json(_))), "{output}");
    }
    for (track, set, checks) in [
        (
            track_line("1", "x", 1.0),
            checked("1", "x", &[]),
            String::new(),
        ),
        (
            String::new(),
            track_line("1", "x", 30.0),
            track_line("1", "x", 30.0),
        ),
    ] {
        assert!(matches!(
            track_result(&track),
            Err(SoundcloudError::Json(_))
        ));
        assert!(matches!(
            set_result(&set, &checks),
            Err(SoundcloudError::Json(_))
        ));
    }
    for search in [track_line("1", "x", 1.0), "not json".to_owned()] {
        assert!(matches!(
            search_result(&[search]),
            Err(SoundcloudError::Json(_))
        ));
    }
}

#[test]
fn error_messages_do_not_leak_details() {
    let err = track_result("not json").unwrap_err();
    assert_eq!(err.to_string(), "SoundCloud lookup failed");
}

#[test]
fn a_short_link_is_checked_where_it_leads() {
    assert_eq!(
        parse_expanded(expanded("https://soundcloud.com/eldjkb/get-lucky?si=x").as_bytes())
            .unwrap(),
        SoundcloudLink::Track("https://soundcloud.com/eldjkb/get-lucky".to_owned())
    );
    assert_eq!(
        parse_expanded(expanded("https://soundcloud.com/lofi_girl/sets/chill-guitar").as_bytes())
            .unwrap(),
        SoundcloudLink::Set("https://soundcloud.com/lofi_girl/sets/chill-guitar".to_owned())
    );
    for (target, expected) in [
        ("https://soundcloud.com/kbass", LinkError::NotTrackOrSet),
        (
            "https://soundcloud.com/kbass/likes",
            LinkError::NotTrackOrSet,
        ),
        (
            "https://soundcloud.com/user/track/s-AbCd",
            LinkError::Private,
        ),
        ("https://example.com/user/track", LinkError::NotSoundcloud),
    ] {
        let result = parse_expanded(expanded(target).as_bytes());
        assert!(
            matches!(&result, Err(SoundcloudError::Link(err)) if *err == expected),
            "{target}: {result:?}"
        );
    }
    let result = parse_expanded(br#"{"_type": "playlist", "entries": []}"#);
    assert!(
        matches!(result, Err(SoundcloudError::Link(LinkError::NotTrackOrSet))),
        "{result:?}"
    );
}

fn pages_of(found: &Found) -> Vec<Option<String>> {
    found
        .tracks
        .iter()
        .map(|track| track.location.page())
        .collect()
}

fn pictures_of(found: &Found) -> Vec<Option<String>> {
    found
        .tracks
        .iter()
        .map(|track| track.picture.as_ref().map(ToString::to_string))
        .collect()
}

#[test]
fn the_lines_ask_for_the_picture() {
    assert!(TRACK_LINE.contains(r#""picture": %(thumbnail)j"#));
    assert!(CHECKED_LINE.contains(r#""picture": %(thumbnail)j"#));
}

#[test]
fn a_track_gives_its_picture_when_it_is_a_web_link() {
    for (picture, expected) in [
        (
            r#""https://i1.sndcdn.com/artworks-1-original.jpg""#,
            Some("https://i1.sndcdn.com/artworks-1-t500x500.jpg"),
        ),
        (
            r#""https://i1.sndcdn.com/artworks-1-original.png?x=1""#,
            Some("https://i1.sndcdn.com/artworks-1-t500x500.jpg?x=1"),
        ),
        (
            r#""https://i1.sndcdn.com/avatars-2-large.jpg""#,
            Some("https://i1.sndcdn.com/avatars-2-large.jpg"),
        ),
        (
            r#""https://i1.sndcdn.com/a-original.dir/cover.jpg""#,
            Some("https://i1.sndcdn.com/a-original.dir/cover.jpg"),
        ),
        ("null", None),
        (r#""file:///etc/passwd""#, None),
        (r#""not a link""#, None),
    ] {
        let line = format!(
            r#"{{"kind": "checked", "id": "293", "title": "Flickermood", "picture": {picture}, "formats": ["hls_aac_96k"]}}"#
        );
        let found = track_result(&line).unwrap();
        assert_eq!(
            pictures_of(&found),
            [expected.map(str::to_owned)],
            "{picture}"
        );
    }
}

#[test]
fn the_tracks_of_a_set_give_their_pictures() {
    let set = [
        set_line("Soulhack", 2),
        r#"{"kind": "track", "id": "1", "title": "One", "duration": 100, "picture": "https://i1.sndcdn.com/one.jpg"}"#.to_owned(),
        track_line("2", "Two", 100.0),
    ]
    .join("\n");
    let found = set_result(&set, "").unwrap();
    assert_eq!(
        pictures_of(&found),
        [Some("https://i1.sndcdn.com/one.jpg".to_owned()), None]
    );
}

#[test]
fn the_lines_ask_for_the_page() {
    assert!(TRACK_LINE.contains(r#""page": %(webpage_url)j"#));
    assert!(CHECKED_LINE.contains(r#""page": %(webpage_url)j"#));
}

#[test]
fn a_track_gives_its_page() {
    let line = r#"{"kind": "checked", "id": "293", "title": "Flickermood", "page": "https://soundcloud.com/forss/flickermood", "formats": ["hls_aac_96k"]}"#;
    let found = track_result(line).unwrap();
    assert_eq!(
        pages_of(&found),
        [Some("https://soundcloud.com/forss/flickermood".to_owned())]
    );
}

#[test]
fn a_page_is_kept_without_its_query() {
    let line = r#"{"kind": "checked", "id": "293", "title": "Flickermood", "page": "https://m.soundcloud.com/forss/flickermood?in=forss/sets/soulhack", "formats": ["hls_aac_96k"]}"#;
    let found = track_result(line).unwrap();
    assert_eq!(
        pages_of(&found),
        [Some("https://soundcloud.com/forss/flickermood".to_owned())]
    );
}

#[test]
fn a_page_that_is_no_track_page_is_left_out_and_the_track_stays() {
    for page in [
        r#""https://soundcloud.com/forss/sets/soulhack""#,
        r#""https://soundcloud.com/forss""#,
        r#""https://soundcloud.com/forss/flick]er""#,
        r#""https://soundcloud.com.evil.example/forss/flickermood""#,
        r#""https://on.soundcloud.com/abc""#,
        r#""not a link""#,
        "null",
    ] {
        let line = format!(
            r#"{{"kind": "checked", "id": "293", "title": "Flickermood", "page": {page}, "formats": ["hls_aac_96k"]}}"#
        );
        let found = track_result(&line).unwrap();
        assert_eq!(pages_of(&found), [None], "{page}");
        assert_eq!(found.tracks[0].title, "Flickermood", "{page}");
    }
}

#[test]
fn the_tracks_of_a_set_give_their_pages() {
    let set = lines(&[
        r#"{"kind": "track", "id": "290", "title": "City Ports", "duration": 180.0, "page": "https://soundcloud.com/forss/city-ports"}"#.to_owned(),
        r#"{"kind": "track", "id": "291", "title": "Soulhack", "duration": 180.0, "page": null}"#.to_owned(),
        set_line("Soulhack", 2),
    ]);
    let found = set_result(&set, "").unwrap();
    assert_eq!(
        pages_of(&found),
        [
            Some("https://soundcloud.com/forss/city-ports".to_owned()),
            None
        ]
    );
}
