use std::num::NonZeroU8;

use tokio::sync::mpsc;

use super::harness::{Harness, author, reply, user};
use crate::{
    config::BotNumber,
    permissions::Role,
    roster::{Seen, Song, Status},
    teamspeak::{ReplyTo, TeamspeakRequest},
};

const HOME: u64 = 1;
const GAMING: u64 = 5;
const SENDER: u64 = 107;

fn bot(number: u8) -> BotNumber {
    BotNumber::from(NonZeroU8::new(number).unwrap())
}

fn join(h: &Harness, number: u8) -> mpsc::Receiver<TeamspeakRequest> {
    let (requests, received) = mpsc::channel(4);
    h.link.roster.started(bot(number), requests);
    received
}

fn be_in(h: &Harness, number: u8, channel: u64) {
    h.link.roster.seen(
        bot(number),
        Some(Seen {
            nickname: format!("DJ Bot {number}"),
            channel,
            channel_name: if channel == HOME {
                "Lobby".to_owned()
            } else {
                format!("Room {channel}")
            },
            home: HOME,
        }),
    );
}

fn private(h: &mut Harness, text: &str) -> Option<String> {
    h.send_from(ReplyTo::Client(7), text)
}

#[tokio::test]
async fn a_busy_bot_sends_a_free_one_which_answers_in_private() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let mut other = join(&h, 2);
    be_in(&h, 1, GAMING);
    be_in(&h, 2, HOME);

    assert_eq!(h.send("!summon"), reply("DJ Bot 2 is on its way"));

    assert!(h.teamspeak_requests().is_empty());
    assert_eq!(
        other.try_recv().unwrap(),
        TeamspeakRequest::Summon {
            sender_id: 1,
            reply_to: ReplyTo::Client(1),
            admin: false,
            relayed: true,
        }
    );
}

#[tokio::test]
async fn an_admin_takes_a_busy_bot_by_its_name() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let mut other = join(&h, 2);
    be_in(&h, 1, HOME);
    be_in(&h, 2, GAMING);
    let admin = author(7, Role::Admin, false);

    assert_eq!(
        private(&mut h, "!summon 2"),
        reply("DJ Bot 2 is busy, !summon without a number brings a free bot")
    );
    assert_eq!(
        h.send_as(ReplyTo::Client(7), &admin, "!summon bot2"),
        reply("DJ Bot 2 is on its way")
    );

    assert!(matches!(
        other.try_recv().unwrap(),
        TeamspeakRequest::Summon { admin: true, .. }
    ));
}

#[tokio::test]
async fn a_free_bot_comes_itself_through_its_client() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let mut other = join(&h, 2);
    be_in(&h, 1, HOME);
    be_in(&h, 2, HOME);

    assert_eq!(private(&mut h, "!summon"), None);

    assert_eq!(
        h.teamspeak_requests(),
        [TeamspeakRequest::Summon {
            sender_id: 7,
            reply_to: ReplyTo::Client(7),
            admin: false,
            relayed: false,
        }]
    );
    assert!(other.try_recv().is_err());
}

#[tokio::test]
async fn no_bot_comes_to_a_channel_with_another_bot_of_the_fleet() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let mut other = join(&h, 2);
    be_in(&h, 1, HOME);
    be_in(&h, 2, SENDER);

    assert_eq!(
        private(&mut h, "!summon"),
        reply("DJ Bot 2 is already in your channel")
    );

    assert!(h.teamspeak_requests().is_empty());
    assert!(other.try_recv().is_err());
}

#[tokio::test]
async fn summon_says_when_no_bot_can_come() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let _other = join(&h, 2);
    be_in(&h, 1, GAMING);
    be_in(&h, 2, GAMING + 1);
    h.link.roster.stopped(bot(3), Status::Down("banned".into()));

    assert_eq!(private(&mut h, "!summon"), reply("every bot is busy"));
    assert_eq!(
        private(&mut h, "!summon 3"),
        reply("bot 3 is not on the server")
    );
    assert_eq!(private(&mut h, "!summon 9"), reply("there is no bot 9"));
    h.link.roster.stopped(bot(3), Status::Parked);
    assert_eq!(
        private(&mut h, "!summon 3"),
        reply(
            "bot 3 waits off the server until it is needed, !summon without a number brings a \
             free bot"
        )
    );
}

#[tokio::test]
async fn a_free_bot_whose_client_is_gone_cannot_come() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    drop(join(&h, 2));
    be_in(&h, 1, GAMING);
    be_in(&h, 2, HOME);

    assert_eq!(
        private(&mut h, "!summon"),
        reply("DJ Bot 2 cannot come now")
    );
}

#[tokio::test]
async fn bot_list_shows_every_bot_to_everyone_and_where_it_is_to_admins() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);
    let admin = author(7, Role::Admin, false);
    let outside = author(8, Role::User, false);

    assert_eq!(
        h.send_as(ReplyTo::Channel, &outside, "!bot list"),
        reply("1. DJ Bot 1: free")
    );
    assert_eq!(
        h.send_as(ReplyTo::Client(7), &admin, "!bot list"),
        reply("1. DJ Bot 1: free, in Lobby")
    );
}

#[tokio::test]
async fn the_fleet_knows_what_the_bot_plays() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let playing = |h: &Harness| h.link.roster.members()[&bot(1)].playing.clone();

    h.add(&["a.mp3"]).await;
    assert_eq!(
        playing(&h),
        Some(Song {
            name: "a".to_owned(),
            paused: false
        })
    );
    h.send("!pause");
    assert!(playing(&h).unwrap().paused);
    h.send("!queue clear");

    assert_eq!(playing(&h), None);
}

fn server(h: &mut Harness, text: &str) -> Vec<(ReplyTo, String)> {
    h.bot.server_message(&user(7), text);
    h.bot.end_turn();
    h.outbox()
}

#[tokio::test]
async fn the_first_bot_on_the_server_answers_the_server_chat_in_private() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);

    assert_eq!(
        server(&mut h, "!bot list"),
        [(ReplyTo::Client(7), "1. DJ Bot 1: free".to_owned())]
    );
}

#[tokio::test]
async fn summon_from_the_server_chat_goes_to_the_bot_and_answers_in_private() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);

    h.bot.server_message(&user(7), "!summon");
    h.bot.end_turn();

    assert_eq!(
        h.teamspeak_requests(),
        [TeamspeakRequest::Summon {
            sender_id: 7,
            reply_to: ReplyTo::Client(7),
            admin: false,
            relayed: false,
        }]
    );
}

#[tokio::test]
async fn other_bots_leave_the_server_chat_to_the_first_one() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let _other = join(&h, 2);

    be_in(&h, 2, HOME);
    assert_eq!(server(&mut h, "!bot list"), []);
    be_in(&h, 1, HOME);

    assert_eq!(server(&mut h, "!bot list").len(), 1);
}

#[tokio::test]
async fn other_commands_on_the_server_chat_get_a_hint_and_chat_gets_nothing() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);

    for text in ["!play song", "!sumon", "!config list"] {
        let replies = server(&mut h, text);
        assert_eq!(replies.len(), 1, "{text}");
        assert_eq!(replies[0].0, ReplyTo::Client(7));
        assert!(
            replies[0].1.starts_with("on the server chat I answer only"),
            "{text}"
        );
    }
    assert_eq!(server(&mut h, "hello everyone"), []);
    assert!(h.is_idle());
}

#[tokio::test]
async fn blocked_people_are_refused_on_the_server_chat_too() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);

    h.bot
        .server_message(&author(7, Role::Blocked, false), "!bot list");
    h.bot.end_turn();

    assert_eq!(
        h.outbox(),
        [(
            ReplyTo::Client(7),
            "you are not allowed to use this bot".to_owned()
        )]
    );
}

#[tokio::test]
async fn a_free_bot_summoned_on_its_channel_answers_on_the_channel() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let _other = join(&h, 2);
    be_in(&h, 1, HOME);
    be_in(&h, 2, HOME);

    assert_eq!(h.send("!summon"), None);

    assert_eq!(
        h.teamspeak_requests(),
        [TeamspeakRequest::Summon {
            sender_id: 1,
            reply_to: ReplyTo::Channel,
            admin: false,
            relayed: false,
        }]
    );
}

#[tokio::test]
async fn the_name_of_a_busy_bot_is_escaped_in_the_reply() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let _other = join(&h, 2);
    be_in(&h, 1, HOME);
    h.link.roster.seen(
        bot(2),
        Some(Seen {
            nickname: "[b]DJ[/b]".to_owned(),
            channel: GAMING,
            channel_name: "Gaming".to_owned(),
            home: HOME,
        }),
    );

    assert_eq!(
        private(&mut h, "!summon bot2"),
        reply("\\[b\\]DJ\\[/b\\] is busy, !summon without a number brings a free bot")
    );
}

#[tokio::test]
async fn an_admin_of_one_bot_does_not_take_another_busy_bot() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let mut other = join(&h, 2);
    be_in(&h, 1, GAMING);
    be_in(&h, 2, HOME);
    let mut admin_here = author(7, Role::Admin, false);
    admin_here.fleet_admin = false;

    assert_eq!(
        h.send_as(ReplyTo::Client(7), &admin_here, "!summon bot2"),
        reply("DJ Bot 2 is on its way")
    );

    assert!(matches!(
        other.try_recv().unwrap(),
        TeamspeakRequest::Summon {
            admin: false,
            relayed: true,
            ..
        }
    ));
    be_in(&h, 2, GAMING + 1);
    assert_eq!(
        h.send_as(ReplyTo::Client(7), &admin_here, "!summon bot2"),
        reply("DJ Bot 2 is busy, !summon without a number brings a free bot")
    );
}

#[tokio::test]
async fn the_details_are_shown_only_in_private_and_only_to_admins_of_the_fleet() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);
    let fleet_admin = author(7, Role::Admin, true);
    let mut admin_here = author(8, Role::Admin, false);
    admin_here.fleet_admin = false;
    let plain = reply("1. DJ Bot 1: free");

    assert_eq!(
        h.send_as(ReplyTo::Channel, &fleet_admin, "!bot list"),
        plain
    );
    assert_eq!(
        h.send_as(ReplyTo::Client(8), &admin_here, "!bot list"),
        plain
    );
    assert_eq!(
        h.send_as(ReplyTo::Client(7), &fleet_admin, "!bot list"),
        reply("1. DJ Bot 1: free, in Lobby")
    );
}

#[tokio::test]
async fn a_wrong_summon_or_bot_on_the_server_chat_gets_its_usage() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    be_in(&h, 1, HOME);

    assert_eq!(
        server(&mut h, "!summon bot0"),
        [(ReplyTo::Client(7), "usage: !summon [number]".to_owned())]
    );
    assert_eq!(
        server(&mut h, "!bot"),
        [(ReplyTo::Client(7), "usage: !bot list".to_owned())]
    );
}

#[tokio::test]
async fn when_no_bot_is_free_the_one_that_joins_is_on_its_way() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let mut other = join(&h, 2);
    be_in(&h, 1, GAMING);

    assert_eq!(h.send("!summon"), reply("bot 2 is on its way"));

    assert!(matches!(
        other.try_recv().unwrap(),
        TeamspeakRequest::Summon { relayed: true, .. }
    ));
}

#[tokio::test]
async fn the_fleet_knows_while_the_bot_looks_up_songs_or_has_a_queue() {
    let mut h = Harness::new();
    let _me = join(&h, 1);
    let working = |h: &Harness| h.link.roster.members()[&bot(1)].working;

    assert_eq!(h.send("!play a.mp3"), None);
    assert!(working(&h));
    h.settle().await;
    assert!(!working(&h));
    h.add(&["b.mp3"]).await;
    assert!(working(&h));
    h.send("!queue clear");

    assert!(!working(&h));
}
