use rstest::rstest;
use system_tests::{Chat, Server, Stack};

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn every_bot_at_home_answers_the_home_channel(#[case] server: Server) {
    let mut stack = Stack::start(server).await;
    let [first, second] = stack.fleet("TestBot").await;
    let mut alice = stack.listener("alice").await;

    alice.wait_for(&first).await;
    alice.wait_for(&second).await;
    alice.say("!ping");

    for bot in [&first, &second] {
        let reply = alice.reply_from(bot).await;
        assert_eq!((reply.chat, reply.text.as_str()), (Chat::Channel, "pong"));
    }
}

#[rstest]
#[case::ts3(Server::Ts3)]
#[case::ts6(Server::Ts6)]
#[tokio::test]
async fn bot_list_names_every_bot(#[case] server: Server) {
    let mut stack = Stack::start(server).await;
    let [first, second] = stack.fleet("TestBot").await;
    let mut alice = stack.listener("alice").await;

    alice.wait_for(&first).await;
    alice.wait_for(&second).await;
    alice.answers_ping(&second).await;
    alice.say_to(&first, "!bot list");

    let reply = alice.reply_from(&first).await;
    assert_eq!(
        (reply.chat, reply.text.as_str()),
        (Chat::Private, "1. TestBot: free\n2. TestBot 2: free")
    );
}
