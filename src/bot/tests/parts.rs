use std::{
    fs,
    num::NonZeroUsize,
    time::{Duration, Instant},
};

use tokio::task::JoinSet;

use super::{
    harness::{Harness, on_channel},
    lookups::{is_running, wait_for},
};
use crate::{
    config::{Destination, Event, Sound},
    events::{Action, Trigger},
    sources::Found,
    teamspeak::TeamspeakRequest,
};

const SCRIPT: &str = r#"
for arg; do target=$arg; done
dir=$(dirname "$0")
track() { printf '{"kind": "track", "id": "%s", "title": "t%s", "duration": 180.0}\n' "$1" "$1"; }
set_line() { printf '{"kind": "set", "title": "Mix", "count": 20}\n'; }
wait_for() { while [ ! -e "$dir/$1" ]; do echo waiting >&2; sleep 0.02; done; }
case "$*" in
    *"--playlist-items 1:10"*)
        for i in 1 2 3 4 5 6 7 8 9 10; do track $i; done
        set_line ;;
    *"--playlist-items 11:"*)
        echo $$ > "$dir/rest.pid"
        wait_for go
        if [ -e "$dir/fail" ]; then echo "ERROR: [soundcloud] 11: HTTP Error 404: Not Found" >&2; exit 1; fi
        if [ -e "$dir/fail_once" ] && [ ! -e "$dir/failed" ]; then touch "$dir/failed"; echo "ERROR: [soundcloud] 11: HTTP Error 503" >&2; exit 1; fi
        for i in 11 12 13 14 15 16 17 18 19 20; do track $i; done
        set_line ;;
    *)
        phrase=${target#ytsearch1:}
        case $phrase in slow*) wait_for first ;; esac
        printf '{"_type": "video", "id": "bbbbbbbbbbb", "title": "%s"}' "$phrase" ;;
esac
"#;

const SET: &str = "!play https://soundcloud.com/lofi_girl/sets/chill-guitar";

fn release(h: &Harness, name: &str) {
    fs::write(h.scripts.as_ref().unwrap().path().join(name), "").unwrap();
}

async fn rest_pid(h: &Harness) -> String {
    wait_for(&h.scripts.as_ref().unwrap().path().join("rest.pid")).await
}

async fn settle_soon(h: &mut Harness) {
    tokio::time::timeout(Duration::from_secs(2), h.settle())
        .await
        .expect("the set was not stopped");
}

pub(super) async fn assert_stopped(pid: &str) {
    let start = Instant::now();
    while is_running(pid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "yt-dlp still runs"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn part_in_the_channel(h: &Harness) {
    let start = Instant::now();
    while h.bot.early_parts.is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "no part came");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_long_set_plays_before_it_is_read_to_the_end() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert_eq!(h.playing(), Some("t1"));
    assert_eq!(h.queued().len(), 9);
    assert!(h.outbox().is_empty());

    release(&h, "go");
    h.settle().await;
    assert_eq!(h.outbox(), on_channel("added 20 songs from Mix"));
    assert_eq!(h.queued().len(), 19);
    assert_eq!(h.queued().last().map(String::as_str), Some("t20"));
}

#[tokio::test]
async fn a_command_after_a_set_waits_for_the_whole_set() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    assert_eq!(h.send("!play later"), None);
    h.next_part().await;
    release(&h, "go");
    h.settle().await;
    let queued = h.queued();
    assert_eq!(queued.len(), 20);
    assert_eq!(queued[18], "t20");
    assert_eq!(queued[19], "later");
}

#[tokio::test]
async fn a_set_after_a_slower_command_waits_for_it() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send("!play slow"), None);
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert_eq!(h.playing(), None);
    assert!(h.queued().is_empty());

    release(&h, "first");
    release(&h, "go");
    h.settle().await;
    assert_eq!(h.playing(), Some("slow"));
    let queued = h.queued();
    assert_eq!(queued.len(), 20);
    assert_eq!(queued[0], "t1");
    assert_eq!(queued[19], "t20");
}

#[tokio::test]
async fn queue_clear_stops_reading_a_set() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    let pid = rest_pid(&h).await;
    assert_eq!(h.send("!queue clear"), None);
    settle_soon(&mut h).await;
    assert_stopped(&pid).await;
    assert!(h.queued().is_empty());
    assert!(h.bot.pending.is_empty());
    assert!(h.outbox().is_empty());
}

#[tokio::test]
async fn a_part_of_a_cleared_set_is_dropped() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    part_in_the_channel(&h).await;
    assert_eq!(h.send("!queue clear"), None);
    assert_eq!(h.send("!play later"), None);
    settle_soon(&mut h).await;
    assert_eq!(h.playing(), Some("later"));
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn a_full_queue_stops_reading_a_set() {
    let mut h = Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.queue.max_len = NonZeroUsize::new(5);
    });
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert_eq!(
        h.outbox(),
        on_channel("the queue is full (5 songs), added 6 of 20 songs from Mix")
    );
    assert!(h.bot.pending.is_empty());
    let pid = rest_pid(&h).await;
    settle_soon(&mut h).await;
    assert_stopped(&pid).await;
    assert_eq!(h.queued().len(), 5);
}

#[tokio::test]
async fn the_queue_filling_up_in_a_later_part_is_told() {
    let mut h = Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.queue.max_len = NonZeroUsize::new(9);
    });
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert!(h.outbox().is_empty());
    release(&h, "go");
    h.settle().await;
    assert_eq!(
        h.outbox(),
        on_channel("the queue is full (9 songs), added 10 of 20 songs from Mix")
    );
}

#[tokio::test]
async fn a_later_part_that_fails_is_told_with_what_was_added() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    release(&h, "fail");
    release(&h, "go");
    assert_eq!(
        h.add_outbox(SET).await,
        on_channel("added 10 of 20 songs from Mix, SoundCloud lookup failed")
    );
    assert_eq!(h.playing(), Some("t1"));
    assert_eq!(h.queued().len(), 9);
}

#[tokio::test]
async fn a_part_sent_just_before_the_end_is_kept() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    release(&h, "go");
    assert_eq!(
        h.add_outbox(SET).await,
        on_channel("added 20 songs from Mix")
    );
    assert_eq!(h.playing(), Some("t1"));
    assert_eq!(h.queued().len(), 19);
}

#[tokio::test]
async fn a_stopped_lookup_does_not_hold_back_a_part_of_another() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    part_in_the_channel(&h).await;
    let mut other = JoinSet::<Result<Found, String>>::new();
    other.spawn(std::future::pending()).abort();
    let cancelled = other.join_next_with_id().await.unwrap();
    h.bot.lookup_done(cancelled);
    h.bot.end_turn();
    assert_eq!(h.playing(), Some("t1"));
    release(&h, "go");
    h.settle().await;
}

#[tokio::test]
async fn a_later_part_is_tried_again_once() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    release(&h, "fail_once");
    release(&h, "go");
    assert_eq!(
        h.add_outbox(SET).await,
        on_channel("added 20 songs from Mix")
    );
    assert_eq!(h.queued().len(), 19);
}

#[tokio::test]
async fn a_later_part_does_not_end_a_goodbye() {
    let mut h = Harness::with_yt_dlp_in(SCRIPT, |config, dir| {
        config.events.on_alone = Event {
            delay: Duration::from_secs(60),
            sound: Some(Sound::File(dir.join("bye.wav"))),
            move_to: Some(Destination::Home),
            ..Event::default()
        };
    });
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert_eq!(h.playing(), Some("t1"));
    h.run(&[Action::Run(Trigger::Alone)]);
    assert_eq!(h.sound(), Some("bye.wav"));
    release(&h, "go");
    h.settle().await;
    assert_eq!(h.sound(), Some("bye.wav"));
}

#[tokio::test]
async fn a_later_part_does_not_start_while_a_goodbye_waits() {
    let mut h = Harness::with_yt_dlp_in(SCRIPT, |config, dir| {
        config.events.on_alone = Event {
            delay: Duration::from_secs(60),
            sound: Some(Sound::File(dir.join("bye.wav"))),
            move_to: Some(Destination::Home),
            ..Event::default()
        };
    });
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    h.run(&[Action::Run(Trigger::Alone)]);
    h.sound_heard();
    assert!(h.teamspeak_requests().is_empty());
    release(&h, "go");
    h.settle().await;
    assert_eq!(h.playing(), None);
    assert!(
        h.teamspeak_requests()
            .contains(&TeamspeakRequest::Move(Destination::Home))
    );
}
