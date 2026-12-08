use std::{fs, io, path::Path};

use super::harness::{Harness, on_channel};
use crate::{
    audio::{AudioError, AudioInput, Decoder},
    player::{Ended, chat_reason},
    sources::{radio::RadioError, twitch::TwitchError, youtube::YoutubeError},
    teamspeak::ReplyTo,
};

#[tokio::test]
async fn failed_track_is_reported_and_the_queue_moves_on() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.fail_current("this video is age-restricted");
    assert_eq!(
        h.outbox(),
        on_channel("could not play a: this video is age-restricted")
    );
    assert_eq!(h.playing(), Some("b"));
}

#[tokio::test]
async fn finished_track_sends_nothing() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.finish_current();
    assert!(h.outbox().is_empty());
}

#[tokio::test]
async fn failure_of_an_old_track_sends_nothing() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let old = h.current_id();
    assert_eq!(h.send("!next"), None);
    h.bot.finished(Ended {
        id: old,
        failure: Some("playback failed".to_owned()),
        end_frame: true,
    });
    assert!(h.outbox().is_empty());
    assert_eq!(h.playing(), Some("b"));
}

#[tokio::test]
async fn failure_while_paused_is_reported() {
    let mut h = Harness::new();
    h.add(&["a.mp3"]).await;
    assert_eq!(h.send("!pause"), None);
    h.fail_current("playback failed");
    assert_eq!(h.outbox(), on_channel("could not play a: playback failed"));
}

#[tokio::test]
async fn unopenable_track_is_reported() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    fs::remove_file(h.dir.path().join("b.mp3")).unwrap();
    h.finish_current();
    assert_eq!(
        h.outbox(),
        on_channel("could not play b: no such file in the music directory")
    );
    assert_eq!(h.playing(), Some("c"));
}

#[tokio::test]
async fn titles_in_messages_cannot_format_the_chat() {
    let mut h = Harness::new();
    fs::write(h.dir.path().join("[b]x.mp3"), b"audio").unwrap();
    h.add(&["[b]x.mp3"]).await;
    h.fail_current("playback failed");
    assert_eq!(
        h.outbox(),
        on_channel("could not play \\[b\\]x: playback failed")
    );
}

#[test]
fn only_known_source_messages_reach_the_chat() {
    let age = AudioError::Input(io::Error::other(YoutubeError::AgeRestricted));
    assert_eq!(chat_reason(&age), "this video is age-restricted");
    let offline = AudioError::Input(io::Error::other(TwitchError::Offline));
    assert_eq!(chat_reason(&offline), "this channel is not live now");
    let stalled = AudioError::Input(io::Error::other(RadioError::Stalled));
    assert_eq!(chat_reason(&stalled), "the radio stopped sending");
    let other = AudioError::Input(io::Error::other("/home/user/secret path"));
    assert_eq!(chat_reason(&other), "playback failed");
    let ffmpeg = AudioError::Output(io::Error::other("ffmpeg said something"));
    assert_eq!(chat_reason(&ffmpeg), "playback failed");
}

struct AgeGatedStream;

impl io::Read for AgeGatedStream {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other(YoutubeError::AgeRestricted))
    }
}

#[test]
fn source_message_survives_the_decoder() {
    let input = AudioInput::Stream(Box::new(AgeGatedStream));
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), input).unwrap();
    while decoder.read_frame().unwrap().is_some() {}
    let err = decoder.finish().unwrap_err();
    assert_eq!(chat_reason(&err), "this video is age-restricted");
}

#[tokio::test]
async fn removing_the_song_decoded_ahead_reports_an_unopenable_next_at_once() {
    let mut h = Harness::new();
    fs::write(h.dir.path().join("d.mp3"), b"audio").unwrap();
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    fs::remove_file(h.dir.path().join("c.mp3")).unwrap();
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(
        h.outbox(),
        on_channel("could not play c: no such file in the music directory")
    );
    assert_eq!(h.playing(), Some("d"));
}

#[tokio::test]
async fn jump_to_an_unopenable_song_reports_it_and_plays_the_next() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    fs::remove_file(h.dir.path().join("b.mp3")).unwrap();
    assert_eq!(h.send("!queue jump 1"), None);
    assert_eq!(
        h.outbox(),
        on_channel("could not play b: no such file in the music directory")
    );
    assert_eq!(h.playing(), Some("c"));
}

#[tokio::test]
async fn songs_that_fail_for_one_reason_are_told_in_one_message() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "b.mp3", "b.mp3", "c.mp3", "b.mp3"])
        .await;
    fs::remove_file(h.dir.path().join("b.mp3")).unwrap();
    fs::remove_file(h.dir.path().join("c.mp3")).unwrap();
    h.finish_current();
    assert_eq!(
        h.outbox(),
        on_channel("could not play 5 songs: no such file in the music directory")
    );
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn songs_that_fail_for_different_reasons_are_told_by_reason() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    fs::remove_file(h.dir.path().join("b.mp3")).unwrap();
    h.fail_current("playback failed");
    assert_eq!(
        h.outbox(),
        [
            (
                ReplyTo::Channel,
                "could not play a: playback failed".to_owned()
            ),
            (
                ReplyTo::Channel,
                "could not play b: no such file in the music directory".to_owned()
            ),
        ]
    );
    assert_eq!(h.playing(), Some("c"));
}

#[tokio::test]
async fn a_music_directory_that_is_gone_is_told_once() {
    let mut h = Harness::with_config_in(|config, dir| {
        config.sources.local.music_dir = Some(dir.join("music"));
    });
    let music = h.dir.path().join("music");
    fs::create_dir(&music).unwrap();
    for name in ["a.mp3", "b.mp3", "c.mp3"] {
        fs::write(music.join(name), b"audio").unwrap();
    }
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    fs::remove_dir_all(&music).unwrap();
    h.finish_current();
    assert_eq!(
        h.outbox(),
        on_channel("could not play 2 songs: the music directory is not available")
    );
    assert_eq!(h.send("!play a.mp3"), None);
    h.settle().await;
    assert_eq!(
        h.outbox(),
        on_channel("the music directory is not available")
    );
}
