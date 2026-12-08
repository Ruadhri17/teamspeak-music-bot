use std::io;

use crate::sources::{logged_cause, soundcloud::SoundcloudError, twitch::TwitchError};

#[test]
fn a_json_error_is_logged_only_where_it_broke() {
    let json = serde_json::from_slice::<u32>(b"\"secret value\"").unwrap_err();
    let line = logged_cause(&TwitchError::Json(json)).unwrap();
    assert!(
        line.contains("unexpected yt-dlp output (Data error at line 1 column"),
        "{line}"
    );
    assert!(!line.contains("secret value"), "{line}");
}

#[test]
fn a_made_up_json_error_has_no_place() {
    let made_up = SoundcloudError::Json(serde::de::Error::custom("unexpected yt-dlp output"));
    assert_eq!(
        logged_cause(&made_up).as_deref(),
        Some("SoundCloud lookup failed: unexpected yt-dlp output")
    );
}

#[test]
fn other_causes_are_logged_whole() {
    let spawn = SoundcloudError::Spawn(io::Error::other("no such file"));
    assert_eq!(
        logged_cause(&spawn).as_deref(),
        Some("yt-dlp could not be started: no such file")
    );
    assert_eq!(logged_cause(&SoundcloudError::NoResults), None);
}
