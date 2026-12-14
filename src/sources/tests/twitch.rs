use std::{io::Read, path::Path, time::Duration};

use url::Url;

use super::fake_yt_dlp;
use crate::{
    audio::AudioInput,
    config::Config,
    process::Stopper,
    sources::{
        Found, Location, QueryType, SearchKind, TrackRef,
        twitch::{
            ChannelName, INFO_LINE, LinkError, Target, TwitchError, open, parse_info, parse_link,
            resolve,
        },
    },
};

fn link(text: &str) -> Result<Target, LinkError> {
    parse_link(&Url::parse(text).unwrap())
}

fn channel(name: &str) -> Target {
    Target::Channel(ChannelName::parse(name).unwrap())
}

#[test]
fn a_channel_link_gives_the_channel_in_lowercase() {
    for text in [
        "https://www.twitch.tv/SomeChannel",
        "https://twitch.tv/somechannel/",
        "https://m.twitch.tv/somechannel?referrer=raid",
        "http://www.twitch.tv/somechannel#chat",
    ] {
        assert_eq!(link(text), Ok(channel("somechannel")), "{text}");
    }
    assert_eq!(link("https://www.twitch.tv/a_b_9"), Ok(channel("a_b_9")));
}

#[test]
fn a_video_link_gives_the_video_from_its_start() {
    assert_eq!(
        link("https://www.twitch.tv/videos/2942754066?t=1h2m3s"),
        Ok(Target::Video(2942754066))
    );
}

#[test]
fn other_pages_of_twitch_are_refused() {
    for text in [
        "https://www.twitch.tv/",
        "https://www.twitch.tv/directory",
        "https://www.twitch.tv/Settings",
        "https://www.twitch.tv/videos",
        "https://www.twitch.tv/videos/12x",
        "https://www.twitch.tv/videos/99999999999999999999999",
        "https://www.twitch.tv/somechannel/videos",
        "https://www.twitch.tv/some-channel",
        "https://www.twitch.tv/abcdefghijklmnopqrstuvwxyz",
        "https://www.twitch.tv/%5Bb%5D",
    ] {
        assert_eq!(link(text), Err(LinkError::NotChannelOrVideo), "{text}");
    }
}

#[test]
fn other_hosts_are_not_twitch() {
    for text in [
        "https://twitch.tv.evil.example/somechannel",
        "https://clips.twitch.tv.evil.example/SomeSlug",
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I",
    ] {
        assert_eq!(link(text), Err(LinkError::NotTwitch), "{text}");
    }
}

#[test]
fn a_target_links_to_its_page() {
    assert_eq!(
        channel("somechannel").url(),
        "https://www.twitch.tv/somechannel"
    );
    assert_eq!(Target::Video(123).url(), "https://www.twitch.tv/videos/123");
    assert_eq!(
        Location::Twitch(channel("somechannel")).page().as_deref(),
        Some("https://www.twitch.tv/somechannel")
    );
}

#[test]
fn only_a_channel_is_live() {
    assert!(Location::Twitch(channel("somechannel")).is_live());
    assert!(!Location::Twitch(Target::Video(123)).is_live());
    assert!(!Location::Local("a.mp3".into()).is_live());
}

fn info(target: Target, line: &str) -> TrackRef {
    parse_info(line.as_bytes(), target).unwrap()
}

#[test]
fn a_live_channel_shows_the_title_the_streamer_gave() {
    let track = info(
        channel("somechannel"),
        r#"{"title": "SomeChannel (live) 2026-12-05 19:51", "description": "Chill beats", "uploader": "SomeChannel", "is_live": true, "duration": null}"#,
    );
    assert_eq!(
        track,
        TrackRef {
            location: Location::Twitch(channel("somechannel")),
            title: "Chill beats".to_owned(),
            artist: Some("SomeChannel".to_owned()),
            duration: None,
            picture: None,
        }
    );
}

#[test]
fn a_live_channel_without_a_title_or_a_name_still_has_both() {
    for line in [
        r#"{"title": "x (live)", "description": null, "uploader": null, "is_live": true, "duration": null}"#,
        r#"{"title": "x (live)", "description": "  ", "uploader": " ", "is_live": true, "duration": null}"#,
    ] {
        let track = info(channel("somechannel"), line);
        assert_eq!(
            track.display_name(),
            "somechannel - live broadcast",
            "{line}"
        );
    }
}

#[test]
fn a_video_keeps_its_title_and_length() {
    let track = info(
        Target::Video(123),
        r#"{"title": "Last night", "description": "x", "uploader": "SomeChannel", "is_live": false, "duration": 6479}"#,
    );
    assert_eq!(track.display_name(), "SomeChannel - Last night");
    assert_eq!(track.duration, Some(Duration::from_secs(6479)));
}

#[test]
fn a_video_without_a_title_is_named_by_its_number() {
    let track = info(
        Target::Video(123),
        r#"{"title": null, "description": null, "uploader": null, "is_live": null, "duration": null}"#,
    );
    assert_eq!(track.display_name(), "video 123");
}

#[test]
fn an_unreadable_line_is_a_failed_lookup() {
    for output in ["", "\n\n", "not json", r#"{"title": 5}"#] {
        let result = parse_info(output.as_bytes(), channel("x"));
        assert!(matches!(result, Err(TwitchError::Json(_))), "{output}");
        assert_eq!(result.unwrap_err().to_string(), "Twitch lookup failed");
    }
}

#[test]
fn the_line_asks_for_every_field() {
    for field in ["title", "description", "uploader", "is_live", "duration"] {
        assert!(
            INFO_LINE.contains(&format!(r#""{field}": %({field})j"#)),
            "{field}"
        );
    }
}

async fn resolved(script: &str, text: &str) -> Result<Found, TwitchError> {
    let (_dir, path) = fake_yt_dlp(script);
    resolve(&path, &QueryType::Link(Url::parse(text).unwrap())).await
}

#[tokio::test]
async fn a_lookup_reads_the_page_with_the_line() {
    let (dir, path) = fake_yt_dlp(&super::logged(
        r#"echo '{"title": "Last night", "description": null, "uploader": "SomeChannel", "is_live": false, "duration": 60}'"#,
    ));
    let found = resolve(
        &path,
        &QueryType::Link(Url::parse("https://twitch.tv/videos/123?t=5s").unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(found.tracks[0].display_name(), "SomeChannel - Last night");
    let runs = super::runs(&dir);
    assert_eq!(runs.len(), 1);
    assert!(
        runs[0].ends_with("https://www.twitch.tv/videos/123"),
        "{}",
        runs[0]
    );
    assert!(runs[0].contains("--simulate"), "{}", runs[0]);
}

#[tokio::test]
async fn an_offline_channel_is_told() {
    let result = resolved(
        "echo 'ERROR: [twitch:stream] somechannel: The channel is not currently live' >&2; exit 1",
        "https://www.twitch.tv/somechannel",
    )
    .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "this channel is not live now"
    );
}

#[tokio::test]
async fn a_missing_channel_or_video_is_told() {
    for (script, text) in [
        (
            "echo 'ERROR: [twitch:stream] nobody: nobody does not exist' >&2; exit 1",
            "https://www.twitch.tv/nobody",
        ),
        (
            "echo 'ERROR: [twitch:vod] 1: Video 1 does not exist' >&2; exit 1",
            "https://www.twitch.tv/videos/1",
        ),
    ] {
        let result = resolved(script, text).await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "no such Twitch channel or video",
            "{text}"
        );
    }
}

#[tokio::test]
async fn other_failures_keep_yt_dlp_output_off_the_chat() {
    let result = resolved(
        "echo 'ERROR: [twitch:stream] secret detail' >&2; exit 1",
        "https://www.twitch.tv/somechannel",
    )
    .await;
    let err = result.unwrap_err();
    assert!(matches!(err, TwitchError::Failed { .. }), "{err:?}");
    assert_eq!(err.to_string(), "Twitch lookup failed");
}

#[tokio::test]
async fn a_bad_link_runs_nothing() {
    let (dir, path) = fake_yt_dlp(&super::logged("exit 1"));
    let result = resolve(
        &path,
        &QueryType::Link(Url::parse("https://www.twitch.tv/directory").unwrap()),
    )
    .await;
    assert!(matches!(
        result,
        Err(TwitchError::Link(LinkError::NotChannelOrVideo))
    ));
    assert!(!dir.path().join("runs").exists());
}

#[tokio::test]
async fn twitch_has_no_search() {
    let mut config = Config::default();
    config.paths.yt_dlp_path = Path::new("/nonexistent/yt-dlp").to_path_buf();
    let result = crate::sources::resolve(
        &config,
        &QueryType::Phrase("chill beats".to_owned()),
        SearchKind::Track,
        Some(crate::config::SourceKind::Twitch),
        std::num::NonZeroUsize::MIN,
        None,
    )
    .await;
    assert_eq!(
        result.unwrap_err(),
        "Twitch takes a link to a channel or a video, it has no search"
    );
}

#[tokio::test]
#[ignore = "runs yt-dlp and needs the network"]
async fn real_missing_channel_is_told() {
    let result = resolve(
        Path::new("yt-dlp"),
        &QueryType::Link(Url::parse("https://www.twitch.tv/zz_no_such_channel_tsm").unwrap()),
    )
    .await;
    assert!(
        matches!(result, Err(TwitchError::NotFound | TwitchError::Offline)),
        "{result:?}"
    );
}

const OFFLINE: &str =
    "echo 'ERROR: [twitch:stream] somechannel: The channel is not currently live' >&2; exit 1";

fn open_stream(path: &Path, target: &Target) -> Box<dyn Read + Send> {
    match open(path, target, &Stopper::new()).unwrap() {
        AudioInput::Stream(reader) => reader,
        AudioInput::File(_) => panic!("expected a stream"),
    }
}

#[test]
fn open_streams_only_the_audio_of_the_page() {
    for (target, page) in [
        (channel("somechannel"), "https://www.twitch.tv/somechannel"),
        (Target::Video(123), "https://www.twitch.tv/videos/123"),
    ] {
        let (dir, path) = fake_yt_dlp(&super::logged("printf audio"));
        let mut data = Vec::new();
        open_stream(&path, &target).read_to_end(&mut data).unwrap();
        assert_eq!(data, b"audio");
        let runs = super::runs(&dir);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].contains("--format bestaudio "), "{}", runs[0]);
        assert!(
            runs[0].contains("--downloader-args ffmpeg_i:-rw_timeout 20000000 "),
            "{}",
            runs[0]
        );
        assert!(runs[0].ends_with(&format!("-- {page}")), "{}", runs[0]);
    }
}

#[test]
fn a_channel_gone_offline_is_told_and_not_retried() {
    let (dir, path) = fake_yt_dlp(&super::logged(OFFLINE));
    let err = open_stream(&path, &channel("somechannel"))
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert_eq!(err.to_string(), "this channel is not live now");
    assert_eq!(super::runs(&dir).len(), 1);
}

#[test]
fn a_failed_start_is_tried_once_more() {
    let (dir, path) = fake_yt_dlp(&super::logged("exit 1"));
    let err = open_stream(&path, &channel("somechannel"))
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(super::runs(&dir).len(), 2);
}

#[tokio::test]
async fn a_lookup_prints_null_for_a_missing_field() {
    let (dir, path) = fake_yt_dlp(&super::logged(
        r#"echo '{"title": "x", "description": null, "uploader": null, "is_live": false, "duration": null}'"#,
    ));
    resolve(
        &path,
        &QueryType::Link(Url::parse("https://www.twitch.tv/videos/123").unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(
        super::runs(&dir)[0],
        format!(
            "--ignore-config --no-warnings --simulate --output-na-placeholder null \
             --format bestaudio --print {INFO_LINE} -- https://www.twitch.tv/videos/123"
        )
    );
}

#[test]
fn short_and_longest_channel_names_are_channels() {
    let longest = "a".repeat(25);
    for name in ["a", "ab", longest.as_str()] {
        assert_eq!(
            link(&format!("https://www.twitch.tv/{name}")),
            Ok(channel(name))
        );
    }
}

#[test]
fn a_video_number_is_only_digits() {
    assert_eq!(
        link("https://www.twitch.tv/videos/+5"),
        Err(LinkError::NotChannelOrVideo)
    );
}

#[test]
fn a_live_channel_never_has_a_length() {
    let track = info(
        channel("somechannel"),
        r#"{"title": "x", "description": "Chill", "uploader": "SomeChannel", "is_live": true, "duration": 3019}"#,
    );
    assert_eq!(track.duration, None);
}

#[tokio::test]
async fn a_reason_is_recognised_in_any_case() {
    let result = resolved(
        "echo 'ERROR: [twitch:stream] somechannel: THE CHANNEL IS NOT CURRENTLY LIVE' >&2; exit 1",
        "https://www.twitch.tv/somechannel",
    )
    .await;
    assert!(matches!(result, Err(TwitchError::Offline)), "{result:?}");
}

#[test]
fn clips_are_refused_with_their_own_reason() {
    for text in [
        "https://clips.twitch.tv/SomeSlug",
        "https://www.twitch.tv/somechannel/clip/SomeSlug",
    ] {
        assert_eq!(link(text), Err(LinkError::Clip), "{text}");
    }
    assert_eq!(
        LinkError::Clip.to_string(),
        "Twitch clips are not supported, add a channel or a video by its link"
    );
}

#[test]
fn the_embedded_player_gives_its_channel_or_video() {
    assert_eq!(
        link("https://player.twitch.tv/?channel=SomeChannel&parent=example.com"),
        Ok(channel("somechannel"))
    );
    for text in [
        "https://player.twitch.tv/?video=v123&parent=example.com",
        "https://player.twitch.tv/?video=123",
    ] {
        assert_eq!(link(text), Ok(Target::Video(123)), "{text}");
    }
    for text in [
        "https://player.twitch.tv/?parent=example.com",
        "https://player.twitch.tv/?channel=directory",
        "https://player.twitch.tv/?channel=%5Bb%5D",
        "https://player.twitch.tv/?video=v12x",
        "https://player.twitch.tv/?video=%2B12",
    ] {
        assert_eq!(link(text), Err(LinkError::NotChannelOrVideo), "{text}");
    }
}

#[test]
fn a_video_of_a_broadcast_that_still_runs_is_refused() {
    let result = parse_info(
        br#"{"title": "Now", "description": null, "uploader": "SomeChannel", "is_live": true, "duration": 3019}"#,
        Target::Video(123),
    );
    let err = result.unwrap_err();
    assert!(matches!(err, TwitchError::StillLive), "{err:?}");
    assert_eq!(
        err.to_string(),
        "this broadcast is still running, add its channel instead"
    );
}

#[tokio::test]
async fn a_lookup_without_a_sound_only_stream_is_told() {
    let result = resolved(
        "echo 'ERROR: [twitch:vod] 123: Requested format is not available. Use --list-formats for a list of available formats' >&2; exit 1",
        "https://www.twitch.tv/videos/123",
    )
    .await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "Twitch offers no sound-only stream of this"
    );
}

#[tokio::test]
async fn only_errors_of_twitch_are_recognised() {
    for script in [
        "echo 'some library: file does not exist' >&2; echo 'ERROR: [twitch:stream] x: HTTP Error 500' >&2; exit 1",
        "echo 'WARNING: [twitch:stream] the channel is not currently live' >&2; exit 1",
    ] {
        let result = resolved(script, "https://www.twitch.tv/somechannel").await;
        assert!(
            matches!(result, Err(TwitchError::Failed { .. })),
            "{script}: {result:?}"
        );
    }
}

#[test]
fn the_line_asks_for_the_picture() {
    assert!(INFO_LINE.contains(r#""picture": %(thumbnail)j"#));
}

#[test]
fn a_broadcast_gives_its_picture() {
    let track = info(
        channel("somechannel"),
        r#"{"title": "x (live)", "description": "Chill beats", "uploader": "SomeChannel", "is_live": true, "duration": null, "picture": "https://static-cdn.jtvnw.net/previews-ttv/live_user_somechannel-1920x1080.jpg"}"#,
    );
    assert_eq!(
        track.picture.as_ref().map(Url::as_str),
        Some("https://static-cdn.jtvnw.net/previews-ttv/live_user_somechannel-1920x1080.jpg")
    );
}
