use std::time::Duration;

use rstest::rstest;
use system_tests::{Chat, Server, Stack, played};

const TONE: f32 = 440.0;

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn the_bot_comes_back_after_the_server_restarts(#[case] server: Server) {
    let (mut stack, bot, alice) = Stack::with_bot(server).await;
    drop(alice);

    stack.restart_server().await;
    let mut bob = stack.listener("bob").await;
    bob.wait_for(&bot).await;
    bob.say("!ping");

    let reply = bob.reply_from(&bot).await;
    assert_eq!((reply.chat, reply.text.as_str()), (Chat::Channel, "pong"));
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn the_song_goes_on_after_the_server_restarts(#[case] server: Server) {
    let (mut stack, bot, mut alice) = Stack::with_bot(server).await;
    alice.say("!play tone.flac");
    alice.say("!play beep.flac");
    alice.wait_for_tone_from(&bot, TONE).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    alice.say("!current");
    let before = alice.reply_from(&bot).await.text;
    assert!(played(&before) >= Duration::from_secs(1), "{before}");
    drop(alice);

    stack.restart_server().await;
    let mut bob = stack.listener("bob").await;
    bob.wait_for(&bot).await;
    bob.wait_for_tone_from(&bot, TONE).await;
    bob.say("!current");

    let after = bob.reply_from(&bot).await.text;
    assert!(after.starts_with("tone (local file, "), "{after}");
    assert!(played(&after) >= played(&before), "{before} then {after}");
    assert!(
        played(&after) <= played(&before) + Duration::from_secs(4),
        "{before} then {after}"
    );
    bob.say("!queue");
    assert_eq!(bob.reply_from(&bot).await.text, "Now: tone\n1. beep");
    let log = stack.bot_log().await;
    let warnings: Vec<_> = log
        .lines()
        .filter(|line| line.contains("audio could not be sent"))
        .collect();
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn a_paused_song_stays_paused_after_the_server_restarts(#[case] server: Server) {
    let (mut stack, bot, mut alice) = Stack::with_bot(server).await;
    alice.say("!play tone.flac");
    alice.wait_for_tone_from(&bot, TONE).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    alice.say("!pause");
    alice.wait_for_silence_from(&bot).await;
    alice.say("!current");
    let before = alice.reply_from(&bot).await.text;
    assert!(before.ends_with(", paused)"), "{before}");
    drop(alice);

    stack.restart_server().await;
    let mut bob = stack.listener("bob").await;
    bob.wait_for(&bot).await;
    bob.say("!current");

    assert_eq!(bob.reply_from(&bot).await.text, before);
    assert_eq!(bob.voice_from(&bot), 0);
    bob.say("!resume");
    bob.wait_for_tone_from(&bot, TONE).await;
}
