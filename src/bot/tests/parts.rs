use std::{fs, num::NonZeroUsize, time::Duration};

use super::harness::{Harness, on_channel};

const SCRIPT: &str = r#"
for arg; do target=$arg; done
dir=$(dirname "$0")
track() { printf '{"kind": "track", "id": "%s", "title": "t%s", "duration": 180.0}\n' "$1" "$1"; }
set_line() { printf '{"kind": "set", "title": "Mix", "count": 20}\n'; }
case "$*" in
    *"--playlist-items 1:10"*)
        for i in 1 2 3 4 5 6 7 8 9 10; do track $i; done
        set_line ;;
    *"--playlist-items 11:"*)
        while [ ! -e "$dir/go" ]; do sleep 0.02; done
        for i in 11 12 13 14 15 16 17 18 19 20; do track $i; done
        set_line ;;
    *) printf '{"_type": "video", "id": "bbbbbbbbbbb", "title": "%s"}' "${target#ytsearch1:}" ;;
esac
"#;

const SET: &str = "!song add https://soundcloud.com/lofi_girl/sets/chill-guitar";

fn go(h: &Harness) {
    fs::write(h.scripts.as_ref().unwrap().path().join("go"), "").unwrap();
}

async fn settle_soon(h: &mut Harness) {
    tokio::time::timeout(Duration::from_secs(2), h.settle())
        .await
        .expect("the set was not stopped");
}

#[tokio::test]
async fn a_long_set_plays_before_it_is_read_to_the_end() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert_eq!(h.playing(), Some("t1"));
    assert_eq!(h.queued().len(), 9);
    assert!(h.outbox().is_empty());

    go(&h);
    h.settle().await;
    assert_eq!(h.outbox(), on_channel("added 20 songs from Mix"));
    assert_eq!(h.queued().len(), 19);
    assert_eq!(h.queued().last().map(String::as_str), Some("t20"));
}

#[tokio::test]
async fn a_command_after_a_set_waits_for_the_whole_set() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    assert_eq!(h.send("!song add later"), None);
    h.next_part().await;
    go(&h);
    h.settle().await;
    let queued = h.queued();
    assert_eq!(queued.len(), 20);
    assert_eq!(queued[18], "t20");
    assert_eq!(queued[19], "later");
}

#[tokio::test]
async fn queue_clear_stops_reading_a_set() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    assert_eq!(h.send(SET), None);
    h.next_part().await;
    assert_eq!(h.send("!queue clear"), None);
    settle_soon(&mut h).await;
    assert!(h.queued().is_empty());
    assert!(h.bot.pending.is_empty());
    assert!(h.outbox().is_empty());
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
    settle_soon(&mut h).await;
    assert_eq!(h.queued().len(), 5);
}

#[tokio::test]
async fn a_part_sent_just_before_the_end_is_kept() {
    let mut h = Harness::with_yt_dlp(SCRIPT);
    go(&h);
    assert_eq!(
        h.add_outbox(SET).await,
        on_channel("added 20 songs from Mix")
    );
    assert_eq!(h.playing(), Some("t1"));
    assert_eq!(h.queued().len(), 19);
}
