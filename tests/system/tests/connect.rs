use rstest::rstest;
use system_tests::{Server, Stack};

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn the_bot_joins_the_server_and_answers_ping(#[case] server: Server) {
    let stack = Stack::start(server).await;
    let bot = stack.bot("TestBot").await;
    let mut alice = stack.listener("alice").await;

    alice.wait_for(&bot).await;
    alice.say("!ping");

    let reply = alice.reply_from(&bot).await;
    assert_eq!(reply.text, "pong");
    assert!(!reply.private, "the bot answered in private: {reply:?}");
}
