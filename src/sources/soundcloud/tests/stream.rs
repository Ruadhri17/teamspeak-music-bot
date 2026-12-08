use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use super::{DRM, GEO, NO_FORMAT, fake_yt_dlp, id};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{
        soundcloud::{SoundcloudError, open},
        tests::runs,
    },
};

fn open_stream(path: &Path) -> Box<dyn Read + Send> {
    match open(path, id("88335161"), &Stopper::new()).unwrap() {
        AudioInput::Stream(reader) => reader,
        AudioInput::File(_) => panic!("expected a stream"),
    }
}

#[test]
fn open_streams_the_track_without_previews_or_the_original() {
    let (dir, path) = fake_yt_dlp("printf audio");
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 1);
    assert!(
        runs[0].contains("--format bestaudio[format_id!=download][format_id!*=preview]"),
        "{}",
        runs[0]
    );
    assert!(
        runs[0].ends_with("-- https://api.soundcloud.com/tracks/88335161"),
        "{}",
        runs[0]
    );
}

#[test]
fn a_stream_leaves_no_files_behind() {
    let (dir, path) = fake_yt_dlp(
        r#"pwd > "$d/cwd"; stat -c %a . > "$d/mode"; printf part > ./--Frag1; printf audio"#,
    );
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    assert_eq!(
        fs::read_to_string(dir.path().join("mode")).unwrap().trim(),
        "700"
    );
    let cwd = PathBuf::from(fs::read_to_string(dir.path().join("cwd")).unwrap().trim());
    assert_ne!(cwd, std::env::current_dir().unwrap());
    assert!(!cwd.exists(), "{}", cwd.display());
}

#[test]
fn a_failed_start_is_tried_once_more() {
    let (dir, path) = fake_yt_dlp("exit 1");
    let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(runs(&dir).len(), 2);
}

#[test]
fn known_stream_failures_are_told_and_not_retried() {
    for (script, message) in [
        (
            NO_FORMAT,
            "SoundCloud offers no stream of this track the bot can play",
        ),
        (GEO, "this track is not available in the bot's country"),
        (
            DRM,
            "this track is protected by DRM, the bot cannot play it",
        ),
        (
            "echo 'ERROR: This format is DRM protected, Try selecting another format' >&2; exit 1",
            "this track is protected by DRM, the bot cannot play it",
        ),
    ] {
        let (dir, path) = fake_yt_dlp(script);
        let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
        assert_eq!(err.to_string(), message);
        assert_eq!(runs(&dir).len(), 1);
    }
}

#[test]
fn missing_yt_dlp_cannot_be_opened() {
    let result = open(Path::new("/nonexistent/yt-dlp"), id("1"), &Stopper::new());
    assert!(matches!(result, Err(SoundcloudError::Spawn(_))));
}

#[test]
#[ignore = "runs yt-dlp and needs the network"]
fn real_open_streams_audio() {
    crate::sources::yt_dlp::use_real_timeouts();
    let mut data = vec![0u8; 4096];
    open_stream(Path::new("yt-dlp"))
        .read_exact(&mut data)
        .unwrap();
}
