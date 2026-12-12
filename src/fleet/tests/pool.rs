use std::{collections::BTreeMap, num::NonZeroU8, time::Duration};

use tokio::time::Instant;

use super::bot;
use crate::{
    config::{BotNumber, FleetConfig},
    fleet::pool::{Moves, Place, Pool},
    roster::{Member, Members, Online, Seen, Song},
};

const HOME: u64 = 1;
const GAMING: u64 = 5;
const LEAVE_AFTER: Duration = Duration::from_secs(300);

fn pool(ready: u8) -> Pool {
    Pool::new(&FleetConfig {
        ready: NonZeroU8::new(ready).unwrap(),
        leave_after: LEAVE_AFTER,
        ..FleetConfig::default()
    })
}

fn at(channel: u64) -> Member {
    Member {
        online: Some(Online {
            seen: Seen {
                uid: None,
                nickname: "DJ Bot".to_owned(),
                channel,
                channel_name: "Room".to_owned(),
                home: HOME,
            },
            since: Instant::now(),
        }),
        away: channel != HOME,
        ..Member::default()
    }
}

fn playing(channel: u64, paused: bool) -> Member {
    Member {
        playing: Some(Song {
            name: "Song".to_owned(),
            paused,
        }),
        ..at(channel)
    }
}

fn places(places: &[(u8, Place)]) -> BTreeMap<BotNumber, Place> {
    places.iter().map(|(n, place)| (bot(*n), *place)).collect()
}

fn members<const N: usize>(members: [(u8, Member); N]) -> Members {
    members
        .into_iter()
        .map(|(n, member)| (bot(n), member))
        .collect()
}

fn joins(numbers: &[u8]) -> Moves {
    Moves {
        join: numbers.iter().copied().map(bot).collect(),
        ..Moves::default()
    }
}

#[test]
fn the_first_ready_bots_start_with_the_service() {
    let three = NonZeroU8::new(3).unwrap();
    assert_eq!(pool(1).at_start(three), 1);
    assert_eq!(pool(2).at_start(three), 2);
    assert_eq!(pool(5).at_start(three), 3);
}

#[test]
fn when_a_bot_is_taken_the_next_parked_one_joins() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Parked), (3, Place::Parked)]);

    let moves = pool.balance(&places, &members([(1, at(GAMING))]), Instant::now());

    assert_eq!(moves, joins(&[2]));
}

#[test]
fn as_many_parked_bots_join_as_are_missing() {
    let mut pool = pool(3);
    let places = places(&[
        (1, Place::Running),
        (2, Place::Parked),
        (3, Place::Stopped),
        (4, Place::Parked),
        (5, Place::Parked),
    ]);

    let moves = pool.balance(&places, &members([(1, at(HOME))]), Instant::now());

    assert_eq!(moves, joins(&[2, 4]));
}

#[test]
fn a_bot_that_joins_or_reconnects_at_home_counts_as_free() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running), (3, Place::Parked)]);

    let moves = pool.balance(
        &places,
        &members([(1, at(GAMING)), (2, Member::default())]),
        Instant::now(),
    );

    assert_eq!(moves, Moves::default());
}

#[test]
fn a_bot_that_plays_at_home_is_free_but_never_leaves() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running), (3, Place::Parked)]);
    let start = Instant::now();
    let members = members([(1, playing(HOME, false)), (2, playing(HOME, true))]);

    pool.balance(&places, &members, start);
    let moves = pool.balance(&places, &members, start + LEAVE_AFTER * 2);

    assert_eq!(moves, Moves::default());
}

#[test]
fn a_free_bot_beyond_ready_leaves_after_leave_after_at_home() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running)]);
    let members = members([(1, at(HOME)), (2, at(HOME))]);
    let start = Instant::now();

    let first = pool.balance(&places, &members, start);
    let before = pool.balance(
        &places,
        &members,
        start + LEAVE_AFTER - Duration::from_secs(1),
    );
    let after = pool.balance(&places, &members, start + LEAVE_AFTER);

    assert_eq!(
        first,
        Moves {
            next: Some(start + LEAVE_AFTER),
            ..Moves::default()
        }
    );
    assert_eq!(before, first);
    assert_eq!(
        after,
        Moves {
            leave: vec![bot(2)],
            ..Moves::default()
        }
    );
}

#[test]
fn free_bots_beyond_ready_leave_each_after_its_own_wait_and_ready_bots_stay() {
    let mut pool = pool(1);
    let places = places(&[
        (1, Place::Running),
        (2, Place::Running),
        (3, Place::Running),
    ]);
    let start = Instant::now();
    pool.balance(
        &places,
        &members([(1, playing(HOME, false)), (2, at(HOME)), (3, at(GAMING))]),
        start,
    );
    let all_home = members([(1, playing(HOME, false)), (2, at(HOME)), (3, at(HOME))]);
    let later = start + Duration::from_secs(60);

    let waiting = pool.balance(&places, &all_home, later);
    let first = pool.balance(&places, &all_home, start + LEAVE_AFTER);
    let both = pool.balance(&places, &all_home, later + LEAVE_AFTER);

    assert_eq!(
        waiting,
        Moves {
            next: Some(start + LEAVE_AFTER),
            ..Moves::default()
        }
    );
    assert_eq!(
        first,
        Moves {
            leave: vec![bot(2)],
            next: Some(later + LEAVE_AFTER),
            ..Moves::default()
        }
    );
    assert_eq!(
        both,
        Moves {
            leave: vec![bot(3), bot(2)],
            ..Moves::default()
        }
    );
}

#[test]
fn the_highest_number_leaves_even_when_a_lower_one_was_idle_longer() {
    let mut pool = pool(1);
    let places = places(&[
        (1, Place::Running),
        (2, Place::Running),
        (3, Place::Running),
    ]);
    let start = Instant::now();
    pool.balance(
        &places,
        &members([(1, at(GAMING)), (2, at(HOME)), (3, at(GAMING))]),
        start,
    );
    let two_home = members([(1, at(GAMING)), (2, at(HOME)), (3, at(HOME))]);
    let later = start + Duration::from_secs(60);
    pool.balance(&places, &two_home, later);

    let first = pool.balance(&places, &two_home, start + LEAVE_AFTER);
    let then = pool.balance(&places, &two_home, later + LEAVE_AFTER);

    assert_eq!(
        first,
        Moves {
            next: Some(later + LEAVE_AFTER),
            ..Moves::default()
        }
    );
    assert_eq!(
        then,
        Moves {
            leave: vec![bot(3)],
            ..Moves::default()
        }
    );
}

#[test]
fn a_lower_bot_does_not_leave_for_a_higher_one_that_plays_or_reconnects_at_home() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running)]);
    let start = Instant::now();

    for higher in [playing(HOME, false), reconnecting(false)] {
        let members = members([(1, at(HOME)), (2, higher)]);
        pool.balance(&places, &members, start);
        let moves = pool.balance(&places, &members, start + LEAVE_AFTER * 2);

        assert_eq!(moves, Moves::default());
    }
}

#[test]
fn a_bot_that_plays_again_starts_its_idle_time_over() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running)]);
    let idle = members([(1, playing(HOME, false)), (2, at(HOME))]);
    let start = Instant::now();
    pool.balance(&places, &idle, start);
    let busy = members([(1, playing(HOME, false)), (2, playing(HOME, false))]);
    let middle = start + LEAVE_AFTER / 2;
    pool.balance(&places, &busy, middle);
    pool.balance(&places, &idle, middle);

    let moves = pool.balance(&places, &idle, start + LEAVE_AFTER);

    assert!(moves.leave.is_empty(), "{moves:?}");
    assert_eq!(moves.next, Some(middle + LEAVE_AFTER));
}

#[test]
fn with_ready_as_large_as_the_fleet_every_bot_stays() {
    let mut pool = pool(5);
    let places = places(&[(1, Place::Running), (2, Place::Running), (3, Place::Parked)]);
    let members = members([(1, at(HOME)), (2, at(GAMING))]);
    let start = Instant::now();

    pool.balance(&places, &members, start);
    let moves = pool.balance(&places, &members, start + LEAVE_AFTER);

    assert_eq!(moves, joins(&[3]));
}

#[test]
fn a_new_ready_and_leave_after_apply_at_once() {
    let mut pool = pool(2);
    let places = places(&[(1, Place::Running), (2, Place::Running)]);
    let members = members([(1, at(HOME)), (2, at(HOME))]);
    let start = Instant::now();
    assert_eq!(pool.balance(&places, &members, start), Moves::default());

    pool.configure(&FleetConfig {
        ready: NonZeroU8::MIN,
        leave_after: Duration::from_secs(60),
        ..FleetConfig::default()
    });
    let moves = pool.balance(&places, &members, start + Duration::from_secs(60));

    assert_eq!(moves.leave, vec![bot(2)]);
}

fn reconnecting(away: bool) -> Member {
    Member {
        away,
        ..Member::default()
    }
}

#[test]
fn a_busy_bot_that_reconnects_is_not_free() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running), (3, Place::Parked)]);
    let start = Instant::now();
    pool.balance(&places, &members([(1, at(GAMING)), (2, at(HOME))]), start);

    let moves = pool.balance(
        &places,
        &members([(1, reconnecting(true)), (2, at(HOME))]),
        start + LEAVE_AFTER * 2,
    );
    let home = pool.balance(
        &places,
        &members([(1, reconnecting(false)), (2, at(GAMING))]),
        start,
    );

    assert_eq!(moves, Moves::default());
    assert_eq!(home, Moves::default());
}

#[test]
fn a_bot_that_looks_up_songs_or_has_a_queue_does_not_leave() {
    let mut pool = pool(1);
    let places = places(&[(1, Place::Running), (2, Place::Running)]);
    let working = Member {
        working: true,
        ..at(HOME)
    };
    let members = members([(1, at(HOME)), (2, working)]);
    let start = Instant::now();

    pool.balance(&places, &members, start);
    let moves = pool.balance(&places, &members, start + LEAVE_AFTER * 2);

    assert_eq!(moves, Moves::default());
}
