use std::time::Duration;

use tokio::time::Instant;

use crate::{
    permissions::Role,
    teamspeak::{ReplyTo, TeamspeakRequest, relayed, request::WaitingSummons},
};

fn summon(sender_id: u16) -> TeamspeakRequest {
    TeamspeakRequest::Summon {
        sender_id,
        reply_to: ReplyTo::Client(sender_id),
        admin: false,
        relayed: true,
    }
}

fn later(sender_id: u16) -> TeamspeakRequest {
    TeamspeakRequest::SendMessage {
        to: ReplyTo::Client(sender_id),
        text: "I cannot come now, try again".to_owned(),
    }
}

#[test]
fn a_summon_passed_on_follows_the_permissions_of_the_bot_that_comes() {
    let to = ReplyTo::Client(7);

    assert_eq!(
        relayed(Role::Blocked, 7, to),
        TeamspeakRequest::SendMessage {
            to,
            text: "you are not allowed to use this bot".to_owned(),
        }
    );
    for (role, admin) in [(Role::Admin, true), (Role::User, false)] {
        assert_eq!(
            relayed(role, 7, to),
            TeamspeakRequest::Summon {
                sender_id: 7,
                reply_to: to,
                admin,
                relayed: true,
            }
        );
    }
}

#[test]
fn a_summon_passed_on_while_the_bot_joins_brings_it_once_it_is_there() {
    let mut waiting = WaitingSummons::default();
    let now = Instant::now();

    waiting.push(now, summon(7));

    assert_eq!(waiting.take(now + Duration::from_secs(5)), vec![summon(7)]);
    assert!(waiting.take(now + Duration::from_secs(5)).is_empty());
}

#[test]
fn the_first_summon_brings_the_bot_and_the_others_hear_it_cannot_come() {
    let mut waiting = WaitingSummons::default();
    let now = Instant::now();

    waiting.push(now, summon(7));
    waiting.push(now, summon(8));
    waiting.push(now, summon(9));

    assert_eq!(waiting.take(now), vec![summon(7), later(8), later(9)]);
}

#[test]
fn a_summon_kept_thirty_seconds_still_brings_the_bot() {
    let mut waiting = WaitingSummons::default();
    let now = Instant::now();

    waiting.push(now, summon(7));
    waiting.push(now + Duration::from_secs(20), summon(8));

    assert_eq!(
        waiting.take(now + Duration::from_secs(30)),
        vec![summon(7), later(8)]
    );
}

#[test]
fn a_summon_that_waited_too_long_for_the_bot_to_join_hears_it_cannot_come() {
    let mut waiting = WaitingSummons::default();
    let now = Instant::now();

    waiting.push(now, summon(7));
    waiting.push(now + Duration::from_secs(20), summon(8));

    assert_eq!(
        waiting.take(now + Duration::from_secs(31)),
        vec![later(7), summon(8)]
    );
}

#[test]
fn a_summon_kept_while_the_bot_stays_off_the_server_is_dropped() {
    let mut waiting = WaitingSummons::default();
    let now = Instant::now();

    waiting.push(now, summon(7));
    waiting.push(now + Duration::from_secs(31), summon(8));

    assert_eq!(waiting.take(now + Duration::from_secs(31)), vec![summon(8)]);
}

#[test]
fn the_sender_the_bot_comes_to_gets_no_second_answer() {
    let mut waiting = WaitingSummons::default();
    let now = Instant::now();

    waiting.push(now, summon(7));
    waiting.push(now, summon(8));
    waiting.push(now, summon(7));

    assert_eq!(waiting.take(now), vec![summon(7), later(8)]);
}
