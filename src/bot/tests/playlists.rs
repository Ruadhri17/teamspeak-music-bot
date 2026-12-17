use std::num::NonZeroUsize;

use super::harness::{Harness, on_channel};
use crate::teamspeak::ReplyTo;

const SCRIPT: &str = r#"
for arg; do target=$arg; done
entry() { printf '{"_type": "url", "id": "%s", "title": "%s"}' "$1" "$2"; }
three="$(entry aaaaaaaaaa1 one),$(entry aaaaaaaaaa2 two),$(entry aaaaaaaaaa3 three)"
case $target in
    *list=PLthree) printf '{"_type": "playlist", "title": "Three", "playlist_count": 3, "entries": [%s]}' "$three" ;;
    *list=PLbig) printf '{"_type": "playlist", "title": "Big", "playlist_count": 10, "entries": [%s]}' "$three" ;;
    *list=PLone) printf '{"_type": "playlist", "title": "One", "playlist_count": 1, "entries": [%s]}' "$(entry aaaaaaaaaa1 one)" ;;
    *list=PLbbcode) printf '{"_type": "playlist", "title": "[b]x", "playlist_count": 1, "entries": [%s]}' "$(entry aaaaaaaaaa1 one)" ;;
    *) printf '{"_type": "video", "id": "bbbbbbbbbbb", "title": "%s"}' "${target#ytsearch5:}" ;;
esac
"#;

const LINK: &str = "https://www.youtube.com/playlist?list=";

fn harness() -> Harness {
    Harness::with_yt_dlp(SCRIPT)
}

fn with_max_len(max_len: usize) -> Harness {
    Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.queue.max_len = NonZeroUsize::new(max_len);
    })
}

#[tokio::test]
async fn playlist_adds_every_song_in_order_and_says_so() {
    let mut h = harness();
    let outbox = h.add_outbox(&format!("!play {LINK}PLthree")).await;
    assert_eq!(outbox, on_channel("added 3 songs from Three"));
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two", "three"]);
}

#[tokio::test]
async fn one_song_playlist_says_song() {
    let mut h = harness();
    let outbox = h.add_outbox(&format!("!play {LINK}PLone")).await;
    assert_eq!(outbox, on_channel("added 1 song from One"));
}

#[tokio::test]
async fn playlist_over_the_limit_says_how_much_was_added() {
    let mut h = harness();
    let outbox = h.add_outbox(&format!("!play {LINK}PLbig")).await;
    assert_eq!(outbox, on_channel("added 3 of 10 songs from Big"));
    assert_eq!(h.queued(), ["two", "three"]);
}

#[tokio::test]
async fn full_queue_in_the_middle_of_a_playlist() {
    let mut h = with_max_len(1);
    let outbox = h.add_outbox(&format!("!play {LINK}PLthree")).await;
    assert_eq!(
        outbox,
        on_channel("the queue is full (1 songs), added 2 of 3 songs from Three")
    );
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two"]);
}

#[tokio::test]
async fn full_queue_before_a_playlist() {
    let mut h = with_max_len(1);
    assert!(h.add_outbox("!play first").await.is_empty());
    assert!(h.add_outbox("!play second").await.is_empty());
    let reply = h.send(&format!("!play {LINK}PLthree"));
    assert_eq!(reply.as_deref(), Some("the queue is full (1 songs)"));
    assert!(h.bot.pending.is_empty());
    assert_eq!(h.playing(), Some("first"));
    assert_eq!(h.queued(), ["second"]);
}

#[tokio::test]
async fn a_full_queue_takes_songs_again_after_a_removal() {
    let mut h = with_max_len(1);
    assert!(h.add_outbox("!play first").await.is_empty());
    assert!(h.add_outbox("!play second").await.is_empty());
    assert!(h.send("!play third").is_some());
    assert_eq!(h.send("!queue remove last"), None);
    assert!(h.add_outbox("!play third").await.is_empty());
    assert_eq!(h.queued(), ["third"]);
}

#[tokio::test]
async fn a_song_decoded_ahead_counts_against_the_limit() {
    let mut h = with_max_len(1);
    assert!(h.add_outbox("!play first").await.is_empty());
    assert!(h.add_outbox("!play second").await.is_empty());
    h.finish_current();
    assert!(h.queued().is_empty());
    let reply = h.send("!play third");
    assert_eq!(reply.as_deref(), Some("the queue is full (1 songs)"));
    assert_eq!(h.send("!queue").as_deref(), Some("Now: first\n1. second"));
}

#[tokio::test]
async fn songs_still_looked_up_may_fill_the_queue_later() {
    let mut h = with_max_len(1);
    assert!(h.add_outbox("!play first").await.is_empty());
    assert_eq!(h.send("!play second"), None);
    assert_eq!(h.send("!play third"), None);
    h.settle().await;
    assert_eq!(h.outbox(), on_channel("the queue is full (1 songs)"));
    assert_eq!(h.queued(), ["second"]);
}

#[tokio::test]
async fn single_video_is_silent() {
    let mut h = harness();
    assert!(h.add_outbox("!play get lucky").await.is_empty());
    assert_eq!(h.playing(), Some("get lucky"));
}

#[tokio::test]
async fn playlist_title_cannot_format_the_chat() {
    let mut h = harness();
    let outbox = h.add_outbox(&format!("!play {LINK}PLbbcode")).await;
    assert_eq!(outbox, on_channel("added 1 song from \\[b\\]x"));
}

#[tokio::test]
async fn playlist_summary_goes_to_the_sender() {
    let mut h = harness();
    let sender = ReplyTo::Client(7);
    let text = format!("!play {LINK}PLone");
    assert_eq!(h.send_from(sender, &text), None);
    h.settle().await;
    assert_eq!(h.outbox(), [(sender, "added 1 song from One".to_owned())]);
}

const LONG: &str = r#"
for a; do [ "$p" = --playlist-items ] && items=$a; p=$a; done
entry() { printf '{"_type": "url", "id": "%s", "title": "%s"}' "$1" "$2"; }
case $items in
    1:*) first="$(entry aaaaaaaaaa1 one)" ;;
    *) first="$(entry aaaaaaaaaa2 two)" ;;
esac
printf '{"_type": "playlist", "title": "Long", "playlist_count": 150, "entries": [%s]}' "$first"
"#;

#[tokio::test]
async fn a_long_playlist_is_queued_in_two_parts_with_one_summary() {
    let mut h = Harness::with_yt_dlp(LONG);
    let outbox = h.add_outbox(&format!("!play {LINK}PLlong")).await;
    assert_eq!(outbox, on_channel("added 2 of 150 songs from Long"));
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two"]);
}
