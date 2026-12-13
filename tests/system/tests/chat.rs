use rstest::rstest;
use system_tests::{Chat, Server, Stack};

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn the_bot_joins_the_server_and_answers_ping(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!ping");

    let reply = alice.reply_from(&bot).await;
    assert_eq!((reply.chat, reply.text.as_str()), (Chat::Channel, "pong"));
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn a_private_message_gets_a_private_answer(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say_to(&bot, "!ping");

    let reply = alice.reply_from(&bot).await;
    assert_eq!((reply.chat, reply.text.as_str()), (Chat::Private, "pong"));
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn a_typo_gets_the_command_it_was_close_to(#[case] server: Server) {
    let (_stack, bot, mut alice) = Stack::with_bot(server).await;

    alice.say("!paly tone.flac");

    let reply = alice.reply_from(&bot).await;
    assert_eq!(reply.chat, Chat::Channel);
    assert!(reply.text.contains("!play"), "{reply:?}");
}
