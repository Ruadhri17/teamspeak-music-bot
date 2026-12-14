use std::time::Duration;

use rstest::rstest;
use system_tests::{Server, Stack, md5_hex};

const UPLOAD: Duration = Duration::from_secs(3);

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn the_bot_shows_its_avatar(#[case] server: Server) {
    let mut stack = Stack::start(server).await;
    let bot = stack.bot_with_avatar("TestBot").await;
    let mut alice = stack.listener("alice").await;
    alice.wait_for(&bot).await;

    let avatar = alice.wait_for_avatar(&bot).await;
    let file = stack.server_file(&avatar.file).await;

    assert_eq!(md5_hex(&file), avatar.hash);
    assert!(file.starts_with(&[0xff, 0xd8]), "the avatar is not a JPEG");
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn an_avatar_that_is_no_image_is_logged_and_the_bot_plays_on(#[case] server: Server) {
    let mut stack = Stack::start(server).await;
    let bot = stack.bot_with_broken_avatar("TestBot").await;
    let mut alice = stack.listener("alice").await;
    alice.wait_for(&bot).await;
    tokio::time::sleep(UPLOAD).await;

    alice.say("!play tone.flac");
    alice.wait_for_tone_from(&bot, 440.0).await;

    assert_eq!(alice.avatar(&bot).hash, "");
    assert!(
        stack
            .bot_log()
            .await
            .contains("teamspeak.avatar: ffmpeg could not read the image")
    );
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn the_avatar_is_not_uploaded_again_after_the_server_restarts(#[case] server: Server) {
    let mut stack = Stack::start(server).await;
    let bot = stack.bot_with_avatar("TestBot").await;
    let mut alice = stack.listener("alice").await;
    alice.wait_for(&bot).await;
    let avatar = alice.wait_for_avatar(&bot).await;

    stack.restart_server().await;
    let mut bob = stack.listener("bob").await;
    bob.wait_for(&bot).await;
    bob.answers_ping(&bot).await;
    tokio::time::sleep(UPLOAD).await;

    assert_eq!(bob.avatar(&bot), avatar);
    assert_eq!(stack.bot_log().await.matches("avatar uploaded").count(), 1);
}
