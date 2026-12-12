use std::{num::NonZeroU8, time::Duration};

use tokio::{sync::mpsc, time::Instant};

use super::{
    Member, Members, Online, Roster, Seen, Song, Status, Summon, Summoner, answers_server_chat,
    came_before, list, name, summon,
};
use crate::config::BotNumber;

const HOME: u64 = 1;
const GAMING: u64 = 5;
const MUSIC: u64 = 6;
const SENDER: u64 = 9;

fn bot(number: u8) -> BotNumber {
    BotNumber::from(NonZeroU8::new(number).unwrap())
}

fn seen(number: u8, channel: u64) -> Seen {
    Seen {
        nickname: format!("DJ Bot {number}"),
        channel,
        channel_name: match channel {
            HOME => "Lobby".to_owned(),
            GAMING => "Gaming".to_owned(),
            MUSIC => "Music".to_owned(),
            other => format!("Room {other}"),
        },
        home: HOME,
    }
}

fn at(number: u8, channel: u64) -> Member {
    Member {
        online: Some(Online {
            seen: seen(number, channel),
            since: Instant::now(),
        }),
        ..Member::default()
    }
}

fn status(status: Status) -> Member {
    Member {
        status,
        ..Member::default()
    }
}

fn fleet(members: impl IntoIterator<Item = (u8, Member)>) -> Members {
    members
        .into_iter()
        .map(|(number, member)| (bot(number), member))
        .collect()
}

fn decide(members: &Members, me: u8, asked: Option<u8>, admin: bool) -> Summon {
    let summoner = Summoner {
        channel: Some(SENDER),
        admin,
        fleet_admin: admin,
    };
    summon(members, bot(me), asked.map(bot), summoner)
}

fn song(name: &str) -> Option<Song> {
    Some(Song {
        name: name.to_owned(),
        paused: false,
    })
}

#[test]
fn a_free_bot_comes_itself() {
    let members = fleet([(1, at(1, HOME)), (2, at(2, HOME))]);

    assert_eq!(decide(&members, 2, None, false), Summon::Me);
}

#[test]
fn a_busy_bot_sends_the_first_free_one() {
    let members = fleet([
        (1, at(1, GAMING)),
        (2, at(2, MUSIC)),
        (3, at(3, HOME)),
        (4, at(4, HOME)),
    ]);

    assert_eq!(decide(&members, 1, None, false), Summon::Other(bot(3)));
}

#[test]
fn an_admin_also_gets_a_free_bot_before_a_busy_one() {
    let members = fleet([(1, at(1, GAMING)), (2, at(2, HOME))]);

    assert_eq!(decide(&members, 1, None, true), Summon::Other(bot(2)));
}

#[test]
fn when_no_bot_is_free_a_user_hears_so_and_an_admin_takes_the_bot() {
    let members = fleet([(1, at(1, GAMING)), (2, at(2, MUSIC))]);

    assert_eq!(decide(&members, 1, None, false), Summon::AllBusy);
    assert_eq!(decide(&members, 1, None, true), Summon::Me);
}

#[test]
fn a_lone_bot_decides_as_before_the_fleet() {
    for channel in [HOME, GAMING] {
        let members = fleet([
            (1, at(1, channel)),
            (2, status(Status::Down("banned".into()))),
        ]);

        assert_eq!(decide(&members, 1, None, false), Summon::Me);
    }
}

#[test]
fn a_bot_in_the_senders_channel_stays_silent() {
    let members = fleet([(1, at(1, SENDER)), (2, at(2, HOME))]);

    assert_eq!(decide(&members, 1, None, false), Summon::Me);
    assert_eq!(decide(&members, 1, Some(1), true), Summon::Me);
}

#[test]
fn no_bot_joins_a_channel_with_another_bot_of_the_fleet() {
    let members = fleet([(1, at(1, HOME)), (2, at(2, SENDER)), (3, at(3, HOME))]);

    assert_eq!(decide(&members, 1, None, true), Summon::There(bot(2)));
    assert_eq!(decide(&members, 1, Some(3), true), Summon::There(bot(2)));
    assert_eq!(decide(&members, 3, Some(3), false), Summon::There(bot(2)));
}

#[test]
fn a_bot_asked_by_name_comes_when_free() {
    let members = fleet([(1, at(1, GAMING)), (2, at(2, HOME))]);

    assert_eq!(decide(&members, 1, Some(2), false), Summon::Other(bot(2)));
    assert_eq!(decide(&members, 2, Some(2), false), Summon::Me);
    assert_eq!(decide(&members, 1, Some(1), false), Summon::Me);
}

#[test]
fn a_busy_bot_asked_by_name_comes_only_for_an_admin() {
    let members = fleet([(1, at(1, HOME)), (2, at(2, GAMING))]);

    assert_eq!(decide(&members, 1, Some(2), false), Summon::Busy(bot(2)));
    assert_eq!(decide(&members, 1, Some(2), true), Summon::Other(bot(2)));
}

#[test]
fn a_bot_off_the_server_is_away_and_one_outside_the_fleet_unknown() {
    let members = fleet([
        (1, at(1, HOME)),
        (2, status(Status::Waiting("kicked".into()))),
        (3, Member::default()),
    ]);

    for asked in [2, 3] {
        assert_eq!(
            decide(&members, 1, Some(asked), true),
            Summon::Away(bot(asked))
        );
    }
    assert_eq!(decide(&members, 1, Some(4), true), Summon::Unknown(bot(4)));
}

#[test]
fn someone_with_a_bot_who_asks_for_another_hears_that_theirs_is_there() {
    let members = fleet([(1, at(1, SENDER)), (2, at(2, HOME))]);

    assert_eq!(decide(&members, 1, Some(2), true), Summon::There(bot(1)));
}

#[test]
fn only_an_admin_of_the_fleet_takes_another_busy_bot() {
    let members = fleet([(1, at(1, HOME)), (2, at(2, GAMING))]);
    let admin_of_bot1 = Summoner {
        channel: Some(SENDER),
        admin: true,
        fleet_admin: false,
    };

    assert_eq!(
        summon(&members, bot(1), Some(bot(2)), admin_of_bot1),
        Summon::Busy(bot(2))
    );
}

#[test]
fn the_list_tells_a_paused_song_from_a_playing_one() {
    let mut paused = at(1, GAMING);
    paused.playing = Some(Song {
        name: "Song".to_owned(),
        paused: true,
    });

    assert_eq!(
        list(&fleet([(1, paused)]), true),
        "1. DJ Bot 1: busy, in Gaming, paused Song"
    );
}

#[test]
fn a_sender_the_bot_cannot_see_goes_to_the_bot() {
    let members = fleet([(1, at(1, GAMING)), (2, at(2, HOME))]);

    let unseen = Summoner {
        channel: None,
        admin: false,
        fleet_admin: false,
    };

    assert_eq!(summon(&members, bot(1), None, unseen), Summon::Me);
    assert_eq!(summon(&members, bot(1), Some(bot(2)), unseen), Summon::Me);
}

#[test]
fn the_first_bot_on_the_server_answers_the_server_chat() {
    let members = fleet([
        (1, status(Status::Waiting("kicked".into()))),
        (2, Member::default()),
        (3, at(3, HOME)),
        (4, at(4, HOME)),
    ]);

    assert!(answers_server_chat(&members, bot(3)));
    assert!(!answers_server_chat(&members, bot(4)));
    assert!(!answers_server_chat(&members, bot(1)));
    assert!(!answers_server_chat(&Members::new(), bot(1)));
}

#[test]
fn the_bot_that_came_later_to_a_channel_leaves_it() {
    let start = Instant::now();
    let mut first = at(1, GAMING);
    let mut later = at(2, GAMING);
    first.online.as_mut().unwrap().since = start;
    later.online.as_mut().unwrap().since = start + Duration::from_secs(1);
    let members = fleet([(1, first), (2, later)]);

    assert_eq!(came_before(&members, bot(2)), Some(bot(1)));
    assert_eq!(came_before(&members, bot(1)), None);
}

#[test]
fn of_two_bots_that_came_at_once_the_higher_number_leaves() {
    let members = fleet([(1, at(1, GAMING)), (2, at(2, GAMING))]);
    let since = members[&bot(1)].online.as_ref().unwrap().since;
    let mut members = members;
    members
        .get_mut(&bot(2))
        .unwrap()
        .online
        .as_mut()
        .unwrap()
        .since = since;

    assert_eq!(came_before(&members, bot(2)), Some(bot(1)));
    assert_eq!(came_before(&members, bot(1)), None);
}

#[test]
fn bots_share_their_home_and_other_channels_alone() {
    let members = fleet([(1, at(1, HOME)), (2, at(2, HOME)), (3, at(3, GAMING))]);

    for number in 1..=3 {
        assert_eq!(came_before(&members, bot(number)), None);
    }
}

#[tokio::test(start_paused = true)]
async fn a_bot_keeps_the_time_it_came_while_it_stays_in_its_channel() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);
    roster.started(bot(1), requests);
    roster.seen(bot(1), Some(seen(1, GAMING)));
    let came = roster.members()[&bot(1)].online.as_ref().unwrap().since;

    tokio::time::sleep(Duration::from_secs(5)).await;
    let mut renamed = seen(1, GAMING);
    renamed.channel_name = "Games".to_owned();
    roster.seen(bot(1), Some(renamed));
    assert_eq!(
        roster.members()[&bot(1)].online.as_ref().unwrap().since,
        came
    );
    roster.seen(bot(1), Some(seen(1, MUSIC)));

    assert_eq!(
        roster.members()[&bot(1)].online.as_ref().unwrap().since,
        came + Duration::from_secs(5)
    );
}

#[test]
fn a_stopped_bot_is_off_the_server_and_plays_nothing() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);
    roster.started(bot(2), requests);
    roster.seen(bot(2), Some(seen(2, GAMING)));
    roster.playing(bot(2), song("Song"));

    roster.stopped(bot(2), Status::Down("banned".into()));
    let members = roster.members();

    let member = &members[&bot(2)];
    assert_eq!(member.status, Status::Down("banned".into()));
    assert!(member.online.is_none() && member.playing.is_none() && member.requests.is_none());
}

#[test]
fn a_reload_brings_a_bot_that_stays_off_back_to_waiting() {
    let roster = Roster::default();
    roster.stopped(bot(2), Status::Down("banned".into()));
    roster.stopped(bot(3), Status::Waiting("kicked".into()));

    roster.revived(bot(2));
    roster.revived(bot(3));

    assert_eq!(
        roster.members()[&bot(2)].status,
        Status::Waiting("banned".into())
    );
    assert_eq!(
        roster.members()[&bot(3)].status,
        Status::Waiting("kicked".into())
    );
}

#[test]
fn the_client_and_the_bot_of_a_bot_outside_the_fleet_change_nothing() {
    let roster = Roster::default();

    roster.seen(bot(2), Some(seen(2, GAMING)));
    roster.playing(bot(2), song("Song"));

    assert!(roster.members().is_empty());
}

fn every_state() -> Members {
    let mut playing = at(2, GAMING);
    playing.playing = song("Artist - Song");
    let mut at_home = at(7, HOME);
    at_home.playing = song("Other Song");
    fleet([
        (1, at(1, HOME)),
        (2, playing),
        (3, Member::default()),
        (4, status(Status::Waiting("kicked by Admin".into()))),
        (5, status(Status::Down("banned by Admin".into()))),
        (6, joining()),
        (7, at_home),
        (8, status(Status::Parked)),
        (9, status(Status::Refused("the server is full".into()))),
    ])
}

#[test]
fn the_list_says_only_whether_each_bot_is_free_busy_or_unavailable() {
    assert_eq!(
        list(&every_state(), false),
        "1. DJ Bot 1: free\n\
         2. DJ Bot 2: busy\n\
         3. unavailable\n\
         4. unavailable\n\
         5. unavailable\n\
         6. free\n\
         7. DJ Bot 7: free\n\
         8. free\n\
         9. unavailable"
    );
}

#[test]
fn admins_also_see_where_each_bot_is_what_it_plays_and_why_it_stopped() {
    assert_eq!(
        list(&every_state(), true),
        "1. DJ Bot 1: free, in Lobby\n\
         2. DJ Bot 2: busy, in Gaming, playing Artist - Song\n\
         3. unavailable, connecting\n\
         4. unavailable, back soon: kicked by Admin\n\
         5. unavailable, off until a reload: banned by Admin\n\
         6. free, joining the server\n\
         7. DJ Bot 7: free, in Lobby, playing Other Song\n\
         8. free, off the server until it is needed\n\
         9. unavailable, could not join the server: the server is full"
    );
}

#[test]
fn the_list_escapes_names_and_fits_one_message_with_every_bot() {
    let members: Members = (1..=20)
        .map(|number| {
            let mut member = at(number, GAMING);
            member.playing = song(&format!("[b]{}[/b]", "x".repeat(300)));
            (bot(number), member)
        })
        .collect();

    let text = list(&members, true);

    assert!(text.len() <= crate::chat::MAX_MESSAGE_LEN, "{}", text.len());
    assert_eq!(text.lines().count(), 20);
    assert!(text.contains("\\[b\\]"), "{text}");
    assert!(!text.contains("[b]"), "{text}");
}

#[test]
fn a_bot_whose_client_leaves_the_server_is_no_longer_on_it() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);
    roster.started(bot(1), requests);
    roster.seen(bot(1), Some(seen(1, HOME)));

    roster.seen(bot(1), None);

    assert!(roster.members()[&bot(1)].online.is_none());
}

#[test]
fn a_bot_that_starts_again_runs_and_is_not_on_the_server_yet() {
    let roster = Roster::default();
    roster.stopped(bot(1), Status::Waiting("kicked".into()));
    let (requests, _keep) = mpsc::channel(1);

    roster.started(bot(1), requests);

    let members = roster.members();
    let member = &members[&bot(1)];
    assert_eq!(member.status, Status::Running);
    assert!(member.online.is_none() && member.requests.is_some());
}

fn joining() -> Member {
    Member {
        joining: true,
        ..Member::default()
    }
}

#[test]
fn a_bot_is_joining_from_its_start_until_its_client_tells_where_it_is() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);

    roster.started(bot(2), requests.clone());
    assert!(roster.members()[&bot(2)].joining);
    roster.seen(bot(2), Some(seen(2, HOME)));
    assert!(!roster.members()[&bot(2)].joining);
    roster.started(bot(2), requests);
    roster.seen(bot(2), None);
    assert!(!roster.members()[&bot(2)].joining);
}

#[test]
fn a_bot_seen_away_from_home_stays_away_while_it_reconnects() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);
    roster.started(bot(2), requests);

    roster.seen(bot(2), Some(seen(2, GAMING)));
    roster.seen(bot(2), None);
    assert!(!roster.members()[&bot(2)].is_free());
    roster.seen(bot(2), Some(seen(2, HOME)));
    roster.seen(bot(2), None);
    assert!(roster.members()[&bot(2)].is_free());
}

#[test]
fn a_bot_that_works_or_plays_is_not_idle() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);
    roster.started(bot(2), requests);
    roster.seen(bot(2), Some(seen(2, HOME)));
    assert!(roster.members()[&bot(2)].is_idle());

    roster.working(bot(2), true);
    assert!(!roster.members()[&bot(2)].is_idle());
    roster.working(bot(2), false);
    roster.playing(bot(2), song("Song"));
    assert!(!roster.members()[&bot(2)].is_idle());
}

#[test]
fn a_bot_that_stops_while_it_joins_is_no_longer_on_its_way() {
    let roster = Roster::default();
    let (requests, _keep) = mpsc::channel(1);
    roster.started(bot(2), requests);

    roster.stopped(bot(2), Status::Waiting("refused".into()));

    assert!(!roster.members()[&bot(2)].joining);
}

#[test]
fn a_parked_bot_asked_by_its_number_waits_off_the_server() {
    let members = fleet([(1, at(1, GAMING)), (2, status(Status::Parked))]);

    assert_eq!(decide(&members, 1, Some(2), false), Summon::Parked(bot(2)));
}

#[test]
fn a_bot_the_server_refused_is_not_brought_by_its_number_or_without_one() {
    let members = fleet([
        (1, at(1, GAMING)),
        (2, at(2, GAMING + 1)),
        (3, status(Status::Refused("the server is full".into()))),
    ]);

    assert_eq!(decide(&members, 1, Some(3), false), Summon::Away(bot(3)));
    assert_eq!(decide(&members, 1, None, false), Summon::AllBusy);
}

#[test]
fn a_bot_is_named_by_its_nickname_while_it_is_on_the_server() {
    let members = fleet([(1, at(1, HOME)), (2, status(Status::Parked))]);

    assert_eq!(name(&members, bot(1)), "DJ Bot 1");
    assert_eq!(name(&members, bot(2)), "bot 2");
    assert_eq!(name(&members, bot(9)), "bot 9");
}

#[test]
fn when_no_bot_is_free_the_one_that_joins_comes() {
    let members = fleet([
        (1, at(1, GAMING)),
        (2, Member::default()),
        (3, joining()),
        (4, joining()),
    ]);

    assert_eq!(decide(&members, 1, None, false), Summon::Other(bot(3)));
    assert_eq!(decide(&members, 1, None, true), Summon::Other(bot(3)));
    assert_eq!(decide(&members, 1, Some(4), false), Summon::Other(bot(4)));
    assert_eq!(decide(&members, 1, Some(2), false), Summon::Away(bot(2)));
}

#[test]
fn a_free_bot_at_home_comes_before_one_that_joins() {
    let members = fleet([(1, at(1, GAMING)), (2, joining()), (3, at(3, HOME))]);

    assert_eq!(decide(&members, 1, None, false), Summon::Other(bot(3)));
}
