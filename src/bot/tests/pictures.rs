use std::{process::Command, sync::Arc, time::Duration};

use super::harness::Harness;
use url::Url;

use super::super::pictures::make_picture;
use crate::{
    config::{EventAvatar, Trigger},
    events::Action,
    sources::radio::tests::{Server, reply, serve},
    teamspeak::{Avatar, TeamspeakRequest, make_avatar},
};

const LINK: &str = "https://soundcloud.com/forss/flickermood";

fn png() -> Vec<u8> {
    let output = Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64",
        ])
        .args([
            "-frames:v",
            "1",
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ])
        .output()
        .expect("ffmpeg is installed");
    assert!(output.status.success());
    output.stdout
}

async fn cover_server() -> (Server, Vec<u8>) {
    let image = png();
    let head = format!(
        "HTTP/1.1 200 OK\nContent-Type: image/png\nContent-Length: {}",
        image.len()
    );
    let server = serve(&[("/cover.png", reply(&head, &image))]).await;
    (server, image)
}

fn soundcloud_track(picture: &str) -> String {
    format!(
        r#"printf '{{"kind": "checked", "id": "293", "title": "Flickermood", "duration": 100, "picture": "{picture}", "formats": ["hls_aac_96k"]}}'"#
    )
}

fn with_picture(picture: &str, avatar: Option<EventAvatar>) -> Harness {
    let mut h = Harness::with_yt_dlp_and(&soundcloud_track(picture), |config| {
        config.events.on_song_start.avatar = avatar;
    });
    h.teamspeak_requests();
    h
}

fn song_avatars(h: &mut Harness) -> Vec<Option<Arc<Avatar>>> {
    h.teamspeak_requests()
        .into_iter()
        .filter_map(|request| match request {
            TeamspeakRequest::SetSongAvatar(avatar) => Some(avatar),
            _ => None,
        })
        .collect()
}

async fn made_of(image: Vec<u8>) -> Arc<Avatar> {
    Arc::new(make_avatar("ffmpeg".as_ref(), image).await.unwrap())
}

#[tokio::test]
async fn a_song_shows_its_picture_until_the_music_ends() {
    let (server, image) = cover_server().await;
    let mut h = with_picture(&server.url("/cover.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    assert!(song_avatars(&mut h).is_empty());
    h.settle_pictures().await;
    assert_eq!(song_avatars(&mut h), [Some(made_of(image).await)]);
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.playing(), None);
    assert_eq!(song_avatars(&mut h), [None]);
}

#[tokio::test]
async fn a_pause_keeps_the_picture() {
    let (server, _) = cover_server().await;
    let mut h = with_picture(&server.url("/cover.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    h.settle_pictures().await;
    song_avatars(&mut h);
    assert_eq!(h.send("!pause"), None);
    assert_eq!(h.paused(), Some("Flickermood"));
    assert!(song_avatars(&mut h).is_empty());
}

#[tokio::test]
async fn without_the_action_the_picture_is_never_fetched() {
    let (server, _) = cover_server().await;
    let mut h = with_picture(&server.url("/cover.png"), None);
    h.add(&[LINK]).await;
    h.settle_pictures().await;
    assert_eq!(h.send("!next"), None);
    assert!(song_avatars(&mut h).is_empty());
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn a_picture_that_cannot_be_fetched_shows_the_avatar_of_the_config() {
    let (server, _) = cover_server().await;
    let mut h = with_picture(&server.url("/gone.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    h.settle_pictures().await;
    assert_eq!(song_avatars(&mut h), [None]);
}

#[tokio::test]
async fn a_picture_that_is_no_image_shows_the_avatar_of_the_config() {
    let server = serve(&[(
        "/cover.png",
        reply("HTTP/1.1 200 OK\nContent-Length: 5", b"hello"),
    )])
    .await;
    let mut h = with_picture(&server.url("/cover.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    h.settle_pictures().await;
    assert_eq!(song_avatars(&mut h), [None]);
}

#[tokio::test]
async fn a_song_without_a_picture_shows_the_avatar_of_the_config_at_once() {
    let mut h = Harness::with_config(|config| {
        config.events.on_song_start.avatar = Some(EventAvatar::Song);
    });
    h.teamspeak_requests();
    h.add(&["a.mp3"]).await;
    assert_eq!(song_avatars(&mut h), [None]);
    assert!(h.bot.pictures.is_empty());
}

#[tokio::test]
async fn the_picture_of_a_song_that_no_longer_plays_is_dropped() {
    let (server, _) = cover_server().await;
    let mut h = Harness::with_yt_dlp_and(&soundcloud_track(&server.url("/cover.png")), |config| {
        config.events.on_song_start.avatar = Some(EventAvatar::Song);
        config.events.on_song_start.delay = Duration::from_secs(3600);
    });
    h.add(&[LINK, LINK]).await;
    h.teamspeak_requests();
    h.run(&[Action::Run(Trigger::SongStart)]);
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.playing(), Some("Flickermood"));
    h.settle_pictures().await;
    assert!(song_avatars(&mut h).is_empty());
}

#[tokio::test]
async fn a_newer_song_stops_the_picture_of_the_one_before() {
    let (server, image) = cover_server().await;
    let mut h = Harness::with_yt_dlp_and(&soundcloud_track(&server.url("/cover.png")), |config| {
        config.events.on_song_start.avatar = Some(EventAvatar::Song);
        config.events.on_song_start.delay = Duration::from_secs(3600);
    });
    h.add(&[LINK, LINK]).await;
    h.teamspeak_requests();
    h.run(&[Action::Run(Trigger::SongStart)]);
    assert_eq!(h.send("!next"), None);
    h.run(&[Action::Run(Trigger::SongStart)]);
    h.settle_pictures().await;
    assert_eq!(song_avatars(&mut h), [Some(made_of(image).await)]);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn a_reload_without_the_action_shows_the_avatar_of_the_config() {
    let (server, _) = cover_server().await;
    let mut h = with_picture(&server.url("/cover.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    h.settle_pictures().await;
    song_avatars(&mut h);
    let mut config = (*h.bot.config()).clone();
    config.events.on_song_start.avatar = None;
    h.bot.apply_config(config);
    assert_eq!(song_avatars(&mut h), [None]);
    assert_eq!(h.send("!next"), None);
    assert!(song_avatars(&mut h).is_empty());
}

#[tokio::test]
async fn a_picture_made_before_a_reload_without_the_action_is_never_shown() {
    let (server, _) = cover_server().await;
    let mut h = with_picture(&server.url("/cover.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    while server.requests().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut config = (*h.bot.config()).clone();
    config.events.on_song_start.avatar = None;
    h.bot.apply_config(config);
    assert_eq!(song_avatars(&mut h), [None]);
    h.settle_pictures().await;
    assert!(song_avatars(&mut h).is_empty());
}

#[tokio::test]
async fn a_reload_that_keeps_the_action_keeps_the_picture() {
    let (server, _) = cover_server().await;
    let mut h = with_picture(&server.url("/cover.png"), Some(EventAvatar::Song));
    h.add(&[LINK]).await;
    h.settle_pictures().await;
    song_avatars(&mut h);
    let mut config = (*h.bot.config()).clone();
    config.queue.max_len = Some(std::num::NonZeroUsize::new(5).unwrap());
    h.bot.apply_config(config);
    assert!(song_avatars(&mut h).is_empty());
}

#[tokio::test]
async fn a_picture_that_cannot_be_made_is_logged_by_its_host_only() {
    let (server, _) = cover_server().await;
    let url = Url::parse(&server.url("/gone/cover.png?token=secret")).unwrap();
    let err = format!(
        "{:#}",
        make_picture("ffmpeg".as_ref(), &url).await.unwrap_err()
    );
    assert_eq!(
        err,
        "the picture of the song from 127.0.0.1: cannot fetch it: the server answered with status 404"
    );
}
