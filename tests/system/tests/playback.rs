use std::time::Duration;

use rstest::rstest;
use system_tests::{Chat, Server, Stack, played};

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn a_local_song_plays_without_a_reply_and_shows_in_current_and_queue(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!play tone.flac");
    alice.wait_for_voice_from(&bot).await;
    alice.nothing_more_from(&bot).await;

    alice.say("!current");
    let current = alice.reply_from(&bot).await.text;
    assert!(current.starts_with("tone (local file, 0:"), "{current}");

    alice.say("!queue");
    assert_eq!(
        alice.reply_from(&bot).await.text,
        "Now: tone\nthe queue is empty"
    );
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn resume_goes_on_where_pause_stopped_the_sound(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!play tone.flac");
    alice.wait_for_voice_from(&bot).await;
    tokio::time::sleep(Duration::from_secs(2)).await;

    alice.say("!pause");
    alice.wait_for_silence_from(&bot).await;
    alice.say("!current");
    let paused = alice.reply_from(&bot).await.text;
    assert!(paused.ends_with(", paused)"), "{paused}");
    assert!(played(&paused) >= Duration::from_secs(1), "{paused}");

    alice.say("!resume");
    alice.wait_for_voice_from(&bot).await;
    alice.say("!current");
    let resumed = alice.reply_from(&bot).await.text;
    assert!(
        played(&resumed) >= played(&paused),
        "{paused} then {resumed}"
    );
    alice.nothing_more_from(&bot).await;
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn next_plays_the_queued_song(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!play tone.flac");
    alice.wait_for_voice_from(&bot).await;
    alice.say("!play beep.flac");
    alice.nothing_more_from(&bot).await;

    alice.say("!queue");
    assert_eq!(alice.reply_from(&bot).await.text, "Now: tone\n1. beep");

    alice.say("!next");
    alice.say("!current");
    let current = alice.reply_from(&bot).await.text;
    assert!(current.starts_with("beep (local file, "), "{current}");
    alice.wait_for_voice_from(&bot).await;
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn queue_clear_stops_the_song_and_empties_the_queue(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!play tone.flac");
    alice.say("!play beep.flac");
    alice.wait_for_voice_from(&bot).await;
    alice.say("!queue");
    assert_eq!(alice.reply_from(&bot).await.text, "Now: tone\n1. beep");

    alice.say("!queue clear");
    alice.wait_for_silence_from(&bot).await;
    alice.say("!current");
    assert_eq!(alice.reply_from(&bot).await.text, "nothing is playing");
    alice.say("!queue");
    assert_eq!(alice.reply_from(&bot).await.text, "the queue is empty");
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn a_missing_file_is_refused(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!play missing.flac");

    let reply = alice.reply_from(&bot).await;
    assert_eq!(reply.chat, Chat::Channel);
    assert!(
        reply.text.contains("no such file in the music directory"),
        "{reply:?}"
    );
    alice.say("!current");
    assert_eq!(alice.reply_from(&bot).await.text, "nothing is playing");
}
