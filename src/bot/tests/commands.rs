use std::{io::Read, num::NonZeroUsize, time::Duration};

use super::harness::{Harness, author, on_channel, reply};
use crate::{
    audio::AudioInput,
    bot::dispatch::clock,
    chat::MAX_MESSAGE_LEN,
    commands::QueuePosition,
    config::Volume,
    permissions::Role,
    player::PlayerError,
    sources::radio::tests::{reply as http_reply, serve},
    teamspeak::{ReplyTo, TeamspeakRequest},
};

#[tokio::test]
async fn current_tells_how_far_the_heard_stream_played() {
    let mut h = Harness::new();
    h.add(&["a.mp3"]).await;
    let stream = h.current_id().0;
    h.heard_for(stream, 83);
    assert_eq!(h.send("!current"), reply("a (local file, 1:23)"));
    h.heard_for(stream + 1, 83);
    assert_eq!(h.send("!current"), reply("a (local file, 0:00)"));
}

#[tokio::test]
async fn current_of_a_tail_tells_its_own_position() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let a = h.current_id().0;
    h.finish_current();
    let b = h.current_id().0;
    assert_ne!(a, b);
    h.heard_for(a, 83);
    assert_eq!(h.send("!current"), reply("a (local file, 1:23)"));
    h.heard_for(b, 1);
    assert_eq!(h.send("!current"), reply("a (local file, 0:00)"));
}

#[tokio::test]
async fn current_of_a_later_paused_song_tells_its_position() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.send("!next");
    let b = h.current_id().0;
    assert_ne!(b, 0);
    h.send("!pause");
    h.heard_for(b, 10);
    assert_eq!(h.send("!current"), reply("b (local file, 0:10, paused)"));
}

const LONG_TRACK: &str =
    r#"printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "Long Mix", "duration": 3725.4}'"#;

#[tokio::test]
async fn current_tells_the_length_when_the_source_knows_it() {
    let mut h = Harness::with_yt_dlp(LONG_TRACK);
    h.add(&["long mix"]).await;
    let stream = h.current_id().0;
    h.heard_for(stream, 65);
    assert_eq!(
        h.send("!current"),
        reply(
            "Long Mix ([url=https://www.youtube.com/watch?v=aaaaaaaaaaa]YouTube[/url], 1:05 / 1:02:05)"
        )
    );
    h.send("!pause");
    assert_eq!(
        h.send("!current"),
        reply(
            "Long Mix ([url=https://www.youtube.com/watch?v=aaaaaaaaaaa]YouTube[/url], 1:05 / 1:02:05, paused)"
        )
    );
}

#[tokio::test]
async fn current_cuts_a_long_title_and_keeps_the_details() {
    let title = "x".repeat(2000);
    let script = format!(
        r#"printf '{{"_type": "video", "id": "aaaaaaaaaaa", "title": "{title}", "duration": 100}}'"#
    );
    let mut h = Harness::with_yt_dlp(&script);
    h.add(&["long title"]).await;
    let reply = h.send("!current").unwrap();
    assert!(reply.len() <= MAX_MESSAGE_LEN, "{}", reply.len());
    assert!(
        reply.ends_with(
            "\u{2026} ([url=https://www.youtube.com/watch?v=aaaaaaaaaaa]YouTube[/url], 0:00 / 1:40)"
        ),
        "{reply}"
    );
}

fn soundcloud_track(page: &str) -> String {
    format!(
        r#"printf '{{"kind": "checked", "id": "293", "title": "Flickermood", "duration": 100, "page": {page}, "formats": ["hls_aac_96k"]}}'"#
    )
}

#[tokio::test]
async fn current_links_the_page_of_a_soundcloud_song() {
    let mut h = Harness::with_yt_dlp(&soundcloud_track(
        r#""https://soundcloud.com/forss/flickermood""#,
    ));
    h.add(&["https://soundcloud.com/forss/flickermood"]).await;
    assert_eq!(
        h.send("!current"),
        reply(
            "Flickermood ([url=https://soundcloud.com/forss/flickermood]SoundCloud[/url], 0:00 / 1:40)"
        )
    );
}

#[tokio::test]
async fn current_of_a_soundcloud_song_without_its_page_has_no_link() {
    for page in ["null", r#""https://soundcloud.com/forss/sets/soulhack""#] {
        let mut h = Harness::with_yt_dlp(&soundcloud_track(page));
        h.add(&["https://soundcloud.com/forss/flickermood"]).await;
        assert_eq!(
            h.send("!current"),
            reply("Flickermood (SoundCloud, 0:00 / 1:40)"),
            "{page}"
        );
    }
}

#[test]
fn clock_shows_minutes_and_hours() {
    for (seconds, shown) in [
        (0.0, "0:00"),
        (59.9, "0:59"),
        (61.0, "1:01"),
        (3599.0, "59:59"),
        (3600.0, "1:00:00"),
        (36_061.0, "10:01:01"),
    ] {
        assert_eq!(clock(Duration::from_secs_f64(seconds)), shown);
    }
}

#[tokio::test]
async fn current_in_every_state() {
    let mut h = Harness::new();
    assert_eq!(h.send("!current"), reply("nothing is playing"));
    h.add(&["a.mp3"]).await;
    assert_eq!(h.send("!current"), reply("a (local file, 0:00)"));
    h.send("!pause");
    assert_eq!(h.send("!current"), reply("a (local file, 0:00, paused)"));
}

#[tokio::test]
async fn queue_show_when_idle_and_empty() {
    let mut h = Harness::new();
    assert_eq!(h.send("!queue"), reply("the queue is empty"));
}

#[tokio::test]
async fn queue_show_with_the_current_track_only() {
    let mut h = Harness::new();
    h.add(&["a.mp3"]).await;
    assert_eq!(h.send("!queue"), reply("Now: a\nthe queue is empty"));
}

#[tokio::test]
async fn queue_show_lists_numbered_tracks() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\n2. c"));
}

#[tokio::test]
async fn queue_show_pages() {
    let mut h = Harness::with_page_size(1);
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\npage 1/2"));
    assert_eq!(h.send("!queue 2"), reply("Now: a\n2. c\npage 2/2"));
    assert_eq!(
        h.send("!queue 3"),
        reply("no such page, the queue is shorter")
    );
}

#[tokio::test]
async fn queue_remove_counts_from_one_and_is_silent() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(h.queued(), ["c"]);
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn queue_remove_last_removes_the_end_and_is_silent() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(h.send("!queue remove last"), None);
    assert_eq!(h.queued(), ["b"]);
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn queue_remove_last_leaves_the_current_song() {
    let mut h = Harness::new();
    h.add(&["a.mp3"]).await;
    assert_eq!(h.send("!queue remove last"), reply("the queue is empty"));
    assert_eq!(h.playing(), Some("a"));
}

fn files(h: &Harness, names: &[&str]) {
    for name in names {
        std::fs::write(h.dir.path().join(name), b"audio").unwrap();
    }
}

#[tokio::test]
async fn queue_remove_by_a_part_of_the_name_in_any_case() {
    let mut h = Harness::new();
    files(&h, &["Get Lucky.mp3", "One More Time.mp3"]);
    h.add(&["a.mp3", "Get Lucky.mp3", "One More Time.mp3"])
        .await;
    assert_eq!(h.send("!queue remove LUCKY"), reply("removed: Get Lucky"));
    assert_eq!(h.queued(), ["One More Time"]);
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn queue_remove_by_name_removes_the_song_that_matches() {
    let mut h = Harness::new();
    files(&h, &["Other.mp3", "Get Lucky.mp3", "Third.mp3"]);
    h.add(&["a.mp3", "Other.mp3", "Get Lucky.mp3", "Third.mp3"])
        .await;
    assert_eq!(h.send("!queue remove lucky"), reply("removed: Get Lucky"));
    assert_eq!(h.queued(), ["Other", "Third"]);
}

#[tokio::test]
async fn queue_remove_by_name_from_an_empty_queue_matches_nothing() {
    let mut h = Harness::new();
    h.add(&["a.mp3"]).await;
    assert_eq!(
        h.send("!queue remove lucky"),
        reply("no song in the queue matches lucky")
    );
}

#[tokio::test]
async fn a_long_name_that_matches_nothing_is_cut_in_the_reply() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let name = "[".repeat(900);
    let answer = h.send(&format!("!queue remove {name}")).unwrap();
    assert!(
        answer.starts_with("no song in the queue matches \\["),
        "{answer}"
    );
    assert!(answer.ends_with('\u{2026}'), "{answer}");
    assert!(answer.len() < 200, "{answer}");
}

#[tokio::test]
async fn queue_remove_by_name_skips_the_current_song() {
    let mut h = Harness::new();
    files(&h, &["Get Lucky.mp3", "Other.mp3"]);
    h.add(&["Get Lucky.mp3", "Other.mp3"]).await;
    assert_eq!(
        h.send("!queue remove lucky"),
        reply("no song in the queue matches lucky")
    );
    assert_eq!(h.queued(), ["Other"]);
}

#[tokio::test]
async fn queue_remove_by_a_name_of_several_songs_removes_nothing() {
    let mut h = Harness::new();
    files(&h, &["Song A.mp3", "Other.mp3", "Song B.mp3"]);
    h.add(&["a.mp3", "Song A.mp3", "Other.mp3", "Song B.mp3"])
        .await;
    assert_eq!(
        h.send("!queue remove song"),
        reply("2 songs match, remove one by its number: 1, 3")
    );
    assert_eq!(h.queued(), ["Song A", "Other", "Song B"]);
}

#[tokio::test]
async fn ten_matches_are_all_listed() {
    let mut h = Harness::new();
    let names: Vec<String> = (1..=10).map(|n| format!("t{n}.mp3")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    files(&h, &names);
    h.add(&["a.mp3"]).await;
    h.add(&names).await;
    assert_eq!(
        h.send("!queue remove t"),
        reply("10 songs match, remove one by its number: 1, 2, 3, 4, 5, 6, 7, 8, 9, 10")
    );
}

#[tokio::test]
async fn many_matches_list_only_the_first_numbers() {
    let mut h = Harness::new();
    let names: Vec<String> = (1..=12).map(|n| format!("t{n}.mp3")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    files(&h, &names);
    h.add(&["a.mp3"]).await;
    h.add(&names).await;
    assert_eq!(
        h.send("!queue remove t"),
        reply("12 songs match, remove one by its number: 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, ...")
    );
}

#[tokio::test]
async fn a_name_that_matches_nothing_cannot_format_the_chat() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    assert_eq!(
        h.send("!queue remove [b]x"),
        reply("no song in the queue matches \\[b\\]x")
    );
    assert_eq!(h.queued(), ["b"]);
}

#[tokio::test]
async fn queue_remove_past_the_end_is_an_error() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    assert_eq!(
        h.send("!queue remove 2"),
        reply("no song at position 2 in the queue")
    );
    assert_eq!(h.queued(), ["b"]);
}

#[tokio::test]
async fn the_name_of_a_removed_song_cannot_format_the_chat() {
    let mut h = Harness::new();
    files(&h, &["[b]x.mp3"]);
    h.add(&["a.mp3", "[b]x.mp3"]).await;
    assert_eq!(h.send("!queue remove x"), reply("removed: \\[b\\]x"));
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn the_name_of_a_long_removed_song_is_cut_to_one_message() {
    let title = "[".repeat(2000);
    let script = format!(
        r#"printf '{{"_type": "video", "id": "aaaaaaaaaaa", "title": "{title}", "duration": 100}}'"#
    );
    let mut h = Harness::with_yt_dlp(&script);
    h.add(&["long title", "long title"]).await;
    let answer = h.send("!queue remove [[[").unwrap();
    assert!(answer.len() <= MAX_MESSAGE_LEN, "{}", answer.len());
    assert!(answer.starts_with("removed: \\[\\["), "{answer}");
    assert!(answer.ends_with('\u{2026}'), "{answer}");
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn queue_remove_a_range_is_silent() {
    let mut h = Harness::new();
    files(&h, &["d.mp3", "e.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]).await;
    assert_eq!(h.send("!queue remove 2..3"), None);
    assert_eq!(h.queued(), ["b", "e"]);
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn queue_remove_a_range_past_the_end_removes_nothing() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(
        h.send("!queue remove 1..3"),
        reply("no song at position 3 in the queue")
    );
    assert_eq!(h.queued(), ["b", "c"]);
}

#[tokio::test]
async fn jump_plays_that_song_and_drops_the_ones_before() {
    let mut h = Harness::new();
    files(&h, &["d.mp3", "e.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    let stop = h.current_stop();
    assert_eq!(h.send("!queue jump 2"), None);
    assert!(stop.is_stopped());
    assert_eq!(h.playing(), Some("c"));
    assert_eq!(h.queued(), ["d"]);
}

#[tokio::test]
async fn jump_to_the_first_plays_it_at_once() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(h.send("!queue jump 1"), None);
    assert_eq!(h.playing(), Some("b"));
    assert_eq!(h.queued(), ["c"]);
}

#[tokio::test]
async fn jump_past_the_end_changes_nothing() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let stop = h.current_stop();
    assert_eq!(
        h.send("!queue jump 2"),
        reply("no song at position 2 in the queue")
    );
    assert!(!stop.is_stopped());
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.queued(), ["b"]);
}

#[tokio::test]
async fn jump_while_paused_plays() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.send("!pause");
    assert_eq!(h.send("!queue jump 2"), None);
    assert_eq!(h.playing(), Some("c"));
    assert!(!h.control().paused);
}

#[tokio::test]
async fn jump_skips_the_heard_end_and_the_song_decoded_ahead() {
    let mut h = Harness::new();
    files(&h, &["d.mp3", "e.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    let b = h.current_id();
    let b_stop = h.current_stop();
    assert_eq!(h.send("!queue jump 3"), None);
    assert!(b_stop.is_stopped());
    assert!(h.control().min_stream_id > b.0);
    assert_eq!(h.playing(), Some("d"));
    assert!(h.queued().is_empty());
    assert_eq!(h.send("!current"), reply("d (local file, 0:00)"));
    h.finish_current_id(b);
    assert_eq!(h.playing(), Some("d"));
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn jump_while_paused_with_the_end_of_a_song_in_the_buffer_plays() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    h.send("!pause");
    assert_eq!(h.send("!queue jump 3"), None);
    assert_eq!(h.playing(), Some("d"));
    assert!(!h.control().paused);
}

#[tokio::test]
async fn numbers_stay_when_the_next_song_starts_decoding_ahead() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\n2. c"));
    h.finish_current();
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\n2. c"));
}

#[tokio::test]
async fn jump_to_the_song_decoded_ahead_skips_the_heard_end() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    let b = h.current_id();
    let b_stop = h.current_stop();
    assert_eq!(h.send("!queue jump 1"), None);
    assert!(!b_stop.is_stopped());
    assert_eq!(h.control().min_stream_id, b.0);
    assert_eq!(h.send("!current"), reply("b (local file, 0:00)"));
    assert_eq!(h.queued(), ["c"]);
}

#[tokio::test]
async fn removing_the_song_decoded_ahead_keeps_the_heard_end() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    let a = h.current_id();
    h.finish_current();
    let b = h.current_id();
    let b_stop = h.current_stop();
    assert_eq!(h.send("!queue remove 1"), None);
    assert!(b_stop.is_stopped());
    assert_eq!(h.control().min_stream_id, 0);
    assert_eq!(h.control().skipped(), [b.0]);
    assert_eq!(h.playing(), Some("c"));
    assert_eq!(h.send("!current"), reply("a (local file, 0:00)"));
    assert_eq!(h.send("!queue"), reply("Now: a\n1. c\n2. d"));
    h.finish_current_id(b);
    assert_eq!(h.playing(), Some("c"));
    h.played(a);
    assert_eq!(h.send("!current"), reply("c (local file, 0:00)"));
    assert_eq!(h.control().skipped(), [b.0]);
    h.played(h.current_id());
    assert!(h.control().skipped().is_empty());
}

#[tokio::test]
async fn next_forgets_the_removed_song_decoded_ahead() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    let b = h.current_id();
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(h.control().skipped(), [b.0]);
    let c = h.current_id();
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.control().min_stream_id, c.0);
    assert!(h.control().skipped().is_empty());
    assert_eq!(h.send("!current"), reply("c (local file, 0:00)"));
}

#[tokio::test]
async fn clear_forgets_the_removed_song_decoded_ahead() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(h.send("!queue clear"), None);
    assert!(h.control().skipped().is_empty());
    assert!(h.is_idle());
}

#[tokio::test]
async fn removing_the_last_song_decoded_ahead_lets_the_end_finish() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let a = h.current_id();
    h.finish_current();
    assert_eq!(h.send("!queue remove last"), None);
    assert_eq!(h.playing(), None);
    assert!(!h.is_idle());
    assert_eq!(h.send("!queue"), reply("Now: a\nthe queue is empty"));
    h.played(a);
    assert!(h.is_idle());
}

#[tokio::test]
async fn removing_the_song_decoded_ahead_while_paused_waits_for_resume() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    h.send("!pause");
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(h.playing(), None);
    assert!(h.control().paused);
    assert_eq!(h.queued(), ["c"]);
    assert_eq!(h.send("!queue"), reply("Now: a\n1. c"));
    assert_eq!(h.send("!resume"), None);
    assert!(!h.control().paused);
    assert_eq!(h.playing(), Some("c"));
}

#[tokio::test]
async fn a_name_finds_the_song_decoded_ahead() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    assert_eq!(h.send("!queue remove B"), reply("removed: b"));
    assert_eq!(h.playing(), Some("c"));
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn a_range_from_one_takes_the_song_decoded_ahead_and_the_queue() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    assert_eq!(h.send("!queue remove 1..2"), None);
    assert_eq!(h.playing(), Some("d"));
    assert!(h.queued().is_empty());
    assert_eq!(h.send("!queue"), reply("Now: a\n1. d"));
}

#[tokio::test]
async fn a_range_past_the_end_leaves_the_song_decoded_ahead() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    let b_stop = h.current_stop();
    assert_eq!(
        h.send("!queue remove 1..3"),
        reply("no song at position 3 in the queue")
    );
    assert!(!b_stop.is_stopped());
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\n2. c"));
}

#[tokio::test]
async fn a_range_going_down_removes_nothing() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    let (two, three) = (NonZeroUsize::new(2).unwrap(), NonZeroUsize::new(3).unwrap());
    assert_eq!(
        h.bot.player.queue_remove(QueuePosition::Range(three..=two)),
        Err(PlayerError::NoSuchPosition(two))
    );
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\n2. c"));
}

#[tokio::test]
async fn removing_a_decoded_short_song_keeps_the_ones_around_it() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    let a = h.current_id();
    h.finish_current();
    let b = h.current_id();
    h.finish_current();
    let c_stop = h.current_stop();
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\n2. c\n3. d"));
    assert_eq!(h.send("!queue remove 1"), None);
    assert!(!c_stop.is_stopped());
    assert_eq!(h.control().skipped(), [b.0]);
    assert_eq!(h.playing(), Some("c"));
    assert_eq!(h.send("!queue"), reply("Now: a\n1. c\n2. d"));
    h.played(a);
    assert_eq!(h.send("!current"), reply("c (local file, 0:00)"));
}

#[tokio::test]
async fn removing_the_song_after_a_decoded_short_one_starts_the_next() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    let b = h.current_id();
    h.finish_current();
    let c = h.current_id();
    assert_eq!(h.send("!queue remove 2"), None);
    assert_eq!(h.control().skipped(), [c.0]);
    assert_eq!(h.playing(), Some("d"));
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(h.control().skipped(), [b.0, c.0]);
    assert_eq!(h.playing(), Some("d"));
    assert_eq!(h.send("!queue"), reply("Now: a\n1. d"));
}

#[tokio::test]
async fn queue_clear_stops_everything() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let id = h.current_id();
    let stop = h.current_stop();
    assert_eq!(h.send("!queue clear"), None);
    assert!(h.is_idle());
    assert!(h.queued().is_empty());
    assert!(stop.is_stopped());
    assert!(h.control().min_stream_id > id.0);
}

#[tokio::test]
async fn ping_answers_pong() {
    let mut h = Harness::new();
    assert_eq!(h.send("!ping"), reply("pong"));
}

#[tokio::test]
async fn summon_is_passed_to_the_client_with_the_sender() {
    let mut h = Harness::new();
    let sender = ReplyTo::Client(7);
    assert_eq!(h.send_from(sender, "!summon"), None);
    assert_eq!(
        h.teamspeak_requests(),
        [TeamspeakRequest::Summon {
            sender_id: 7,
            reply_to: sender,
            admin: false,
        }]
    );
    assert!(h.is_idle());
}

#[tokio::test]
async fn summon_by_an_admin_is_marked() {
    let mut h = Harness::new();
    let admin = author(7, Role::Admin, false);
    assert_eq!(h.send_as(ReplyTo::Client(7), &admin, "!summon"), None);
    assert_eq!(
        h.teamspeak_requests(),
        [TeamspeakRequest::Summon {
            sender_id: 7,
            reply_to: ReplyTo::Client(7),
            admin: true,
        }]
    );
}

#[tokio::test]
async fn unsupported_source_replies_and_keeps_idle() {
    let mut h = Harness::new();
    for source in ["tidal", "spotify"] {
        assert_eq!(
            h.add_outbox(&format!("!play --source {source} x")).await,
            on_channel("this source is not supported yet")
        );
        assert!(h.is_idle());
    }
}

#[tokio::test]
async fn youtube_without_yt_dlp_replies_and_keeps_idle() {
    let mut h = Harness::new();
    assert_eq!(
        h.add_outbox("!play --source youtube daft punk").await,
        on_channel("yt-dlp could not be started")
    );
    assert!(h.is_idle());
}

#[tokio::test]
async fn help_is_sent_to_the_chat() {
    let mut h = Harness::new();
    let help = h.send("!help").unwrap();
    assert!(help.starts_with("Available commands:\n!play "), "{help}");
    assert!(h.is_idle());
}

#[tokio::test]
async fn titles_cannot_format_the_chat() {
    let mut h = Harness::new();
    std::fs::write(h.dir.path().join("[url=https]x[b].mp3"), b"audio").unwrap();
    h.add(&["a.mp3", "[url=https]x[b].mp3"]).await;
    assert_eq!(
        h.send("!queue"),
        reply("Now: a\n1. \\[url=https\\]x\\[b\\]")
    );
    h.track_heard();
    assert_eq!(
        h.send("!current"),
        reply("\\[url=https\\]x\\[b\\] (local file, 0:00)")
    );
}

#[tokio::test]
async fn volume_starts_at_the_default_and_is_shown() {
    let mut h = Harness::new();
    assert_eq!(h.control().volume, Volume::new(50).unwrap());
    assert_eq!(h.send("!volume"), reply("volume: 50"));
}

#[tokio::test]
async fn setting_the_volume_is_silent_and_reaches_the_client() {
    let mut h = Harness::new();
    assert_eq!(h.send("!volume 30"), None);
    assert_eq!(h.control().volume, Volume::new(30).unwrap());
    assert_eq!(h.send("!volume"), reply("volume: 30"));
    assert_eq!(h.send("!volume 0"), None);
    assert_eq!(h.control().volume, Volume::new(0).unwrap());
}

#[tokio::test]
async fn volume_above_the_maximum_is_refused() {
    let mut h = Harness::with_config(|config| {
        config.audio.default_volume = Volume::new(20).unwrap();
        config.audio.max_volume = Volume::new(60).unwrap();
    });
    assert_eq!(h.send("!volume 61"), reply("the highest volume is 60"));
    assert_eq!(h.control().volume, Volume::new(20).unwrap());
    assert_eq!(h.send("!volume 60"), None);
    assert_eq!(h.control().volume, Volume::new(60).unwrap());
}

#[tokio::test]
async fn volume_does_not_touch_playback() {
    let mut h = Harness::new();
    h.add(&["a.mp3"]).await;
    let stream = h.current_id();
    assert_eq!(h.send("!volume 10"), None);
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.current_id(), stream);
    assert!(!h.control().paused);
}

#[tokio::test]
async fn queue_show_fits_long_titles_into_one_message() {
    let mut h = Harness::new();
    let names: Vec<String> = (0..17)
        .map(|n| format!("{n:02} {}", "Very Long Title [Official Video] ".repeat(4)))
        .collect();
    for name in &names {
        std::fs::write(h.dir.path().join(format!("{name}.mp3")), b"audio").unwrap();
    }
    let files: Vec<String> = names.iter().map(|name| format!("{name}.mp3")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    h.add(&files).await;
    let text = h.send("!queue").unwrap();
    assert!(text.len() <= crate::chat::MAX_MESSAGE_LEN, "{}", text.len());
    assert!(text.starts_with("Now: 00 Very Long"), "{text}");
    assert!(text.contains("15. 15 Very Long"), "{text}");
    assert!(text.ends_with("page 1/2"), "{text}");
    assert!(text.lines().all(|line| line.chars().count() < 70), "{text}");
}

async fn full_page_of(h: &mut Harness, title: impl Fn(usize) -> String) {
    let names: Vec<String> = (0..16).map(|i| format!("{}.mp3", title(i))).collect();
    for name in &names {
        std::fs::write(h.dir.path().join(name), b"audio").unwrap();
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    h.add(&names).await;
}

fn assert_whole_page(text: &str) {
    assert!(text.len() <= MAX_MESSAGE_LEN, "{} bytes", text.len());
    assert!(text.lines().any(|line| line.starts_with("15. ")), "{text}");
    assert!(!text.lines().any(|line| line == "…"), "{text}");
}

#[tokio::test]
async fn a_page_of_long_korean_titles_shows_every_entry() {
    let mut h = Harness::new();
    full_page_of(&mut h, |i| format!("{}{i:02}", "노래".repeat(24))).await;
    let text = h.send("!queue").unwrap();
    assert_whole_page(&text);
    assert_eq!(
        h.send("!queue 2"),
        reply("no such page, the queue is shorter")
    );
}

#[tokio::test]
async fn a_page_of_emoji_titles_shows_every_entry() {
    let mut h = Harness::new();
    full_page_of(&mut h, |i| format!("{}{i:02}", "🎵".repeat(48))).await;
    assert_whole_page(&h.send("!queue").unwrap());
}

#[tokio::test]
async fn escaped_brackets_count_toward_the_page() {
    let mut h = Harness::new();
    full_page_of(&mut h, |i| format!("{}{i:02}", "[b]".repeat(16))).await;
    let text = h.send("!queue").unwrap();
    assert_whole_page(&text);
    assert!(text.contains("\\[b\\]"), "{text}");
}

#[tokio::test]
async fn short_titles_are_not_cut() {
    let mut h = Harness::new();
    full_page_of(&mut h, |i| format!("Dancing Queen {i:02}")).await;
    let text = h.send("!queue").unwrap();
    assert_whole_page(&text);
    assert!(text.contains("15. Dancing Queen 15"), "{text}");
}

#[tokio::test]
async fn the_largest_page_of_long_titles_fits() {
    let mut h = Harness::with_page_size(30);
    let names: Vec<String> = (0..31)
        .map(|i| format!("{}{i:02}.mp3", "가".repeat(48)))
        .collect();
    for name in &names {
        std::fs::write(h.dir.path().join(name), b"audio").unwrap();
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    h.add(&names).await;
    let text = h.send("!queue").unwrap();
    assert!(text.len() <= MAX_MESSAGE_LEN, "{} bytes", text.len());
    assert!(text.lines().any(|line| line.starts_with("30. ")), "{text}");
}

const TWITCH_LIVE: &str = r#"printf '{"title": "x (live)", "description": "Chill [b]beats[/b]", "uploader": "SomeChannel", "is_live": true, "duration": null}'"#;

#[tokio::test]
async fn current_of_a_live_channel_links_it_and_says_live() {
    let mut h = Harness::with_yt_dlp(TWITCH_LIVE);
    h.add(&["https://www.twitch.tv/SomeChannel"]).await;
    let stream = h.current_id().0;
    h.heard_for(stream, 65);
    assert_eq!(
        h.send("!current"),
        reply(
            "SomeChannel - Chill \\[b\\]beats\\[/b\\] ([url=https://www.twitch.tv/somechannel]Twitch[/url], live 1:05)"
        )
    );
}

#[tokio::test]
async fn an_offline_channel_is_told_and_nothing_is_queued() {
    let mut h = Harness::with_yt_dlp(
        "echo 'ERROR: [twitch:stream] somechannel: The channel is not currently live' >&2; exit 1",
    );
    assert_eq!(
        h.add_outbox("!play twitch.tv/somechannel").await,
        on_channel("this channel is not live now")
    );
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_twitch_search_is_refused() {
    let mut h = Harness::with_yt_dlp(TWITCH_LIVE);
    assert_eq!(
        h.add_outbox("!play --source twitch chill").await,
        on_channel("Twitch takes a link to a channel or a video, it has no search")
    );
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_twitch_clip_is_refused_and_never_searched() {
    let mut h = Harness::with_yt_dlp(TWITCH_LIVE);
    for text in [
        "!play clips.twitch.tv/SomeSlug",
        "!play https://clips.twitch.tv/SomeSlug",
    ] {
        assert_eq!(
            h.add_outbox(text).await,
            on_channel("Twitch clips are not supported, add a channel or a video by its link"),
            "{text}"
        );
    }
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_failed_live_channel_is_told_by_its_channel_and_title() {
    let mut h = Harness::with_yt_dlp(TWITCH_LIVE);
    h.add(&["https://www.twitch.tv/somechannel"]).await;
    h.fail_current("this channel is not live now");
    assert_eq!(
        h.outbox(),
        on_channel(
            "could not play SomeChannel - Chill \\[b\\]beats\\[/b\\]: this channel is not live now"
        )
    );
}

const RADIO: &str = "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-name: Test [FM]\nicy-url: https://test.example/\nicy-metaint: 4\nConnection: close";

fn radio_body() -> Vec<u8> {
    let mut body = b"abcd".to_vec();
    body.push(3);
    let mut block = b"StreamTitle='Artist - [b]Title[/b]';".to_vec();
    block.resize(48, 0);
    body.extend(block);
    body.extend_from_slice(b"efgh");
    body
}

#[tokio::test]
async fn current_of_a_radio_shows_its_song_and_links_its_page() {
    let server = serve(&[("/live?rj-tok=secret", http_reply(RADIO, &radio_body()))]).await;
    let mut h = Harness::new();
    h.keep_inputs();
    h.add(&[&server.url("/live?rj-tok=secret")]).await;
    assert_eq!(
        h.send("!current"),
        reply("Test \\[FM\\] ([url=https://test.example/]radio[/url], live 0:00)")
    );
    let AudioInput::Stream(mut input) = h.take_input() else {
        panic!("a radio is a stream");
    };
    let audio = tokio::task::spawn_blocking(move || {
        let mut audio = Vec::new();
        let mut buf = [0u8; 4];
        while let Ok(n @ 1..) = input.read(&mut buf) {
            audio.extend_from_slice(&buf[..n]);
        }
        audio
    })
    .await
    .unwrap();
    assert_eq!(audio, b"abcdefgh");
    h.heard_for(h.current_id().0, 65);
    assert_eq!(
        h.send("!current"),
        reply(
            "Test \\[FM\\]: Artist - \\[b\\]Title\\[/b\\] ([url=https://test.example/]radio[/url], live 1:05)"
        )
    );
    let queue = h.send("!queue").unwrap_or_default();
    assert!(!queue.contains("secret"), "{queue}");
}

#[tokio::test]
async fn a_radio_search_that_fails_is_told() {
    let mut h = Harness::new();
    assert_eq!(
        h.add_outbox("!play --source radio jazz").await,
        on_channel("the radio search is not available, try again later")
    );
    assert_eq!(
        h.add_outbox("!play --album --source radio jazz").await,
        on_channel("the radio search finds stations, not albums or playlists")
    );
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_failed_radio_is_told_by_its_name() {
    let server = serve(&[("/live", http_reply(RADIO, b""))]).await;
    let mut h = Harness::new();
    h.add(&[&server.url("/live")]).await;
    h.fail_current("the radio connection dropped");
    assert_eq!(
        h.outbox(),
        on_channel("could not play Test \\[FM\\]: the radio connection dropped")
    );
}

#[tokio::test]
async fn current_of_a_radio_with_a_long_page_still_fits() {
    let page = format!("https://test.example/{}", "a".repeat(1100));
    let head =
        format!("HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-name: Test FM\nicy-url: {page}");
    let server = serve(&[("/live", http_reply(&head, b""))]).await;
    let mut h = Harness::new();
    h.add(&[&server.url("/live")]).await;
    assert_eq!(h.send("!current"), reply("Test FM (radio, live 0:00)"));
}

#[tokio::test]
async fn current_of_a_paused_radio_keeps_its_song() {
    let server = serve(&[("/live", http_reply(RADIO, &radio_body()))]).await;
    let mut h = Harness::new();
    h.keep_inputs();
    h.add(&[&server.url("/live")]).await;
    let AudioInput::Stream(mut input) = h.take_input() else {
        panic!("a radio is a stream");
    };
    tokio::task::spawn_blocking(move || {
        let mut buf = [0u8; 4];
        while let Ok(1..) = input.read(&mut buf) {}
    })
    .await
    .unwrap();
    h.send("!pause");
    assert_eq!(
        h.send("!current"),
        reply(
            "Test \\[FM\\]: Artist - \\[b\\]Title\\[/b\\] ([url=https://test.example/]radio[/url], live 0:00, paused)"
        )
    );
}

#[tokio::test]
async fn next_keeps_skipping_a_removed_song_behind_the_next_end() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    let b = h.current_id();
    h.finish_current();
    let c = h.current_id();
    assert_eq!(h.send("!queue remove 2"), None);
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.control().min_stream_id, b.0);
    assert_eq!(h.control().skipped(), [c.0]);
    assert_eq!(h.send("!current"), reply("b (local file, 0:00)"));
    assert_eq!(h.send("!queue"), reply("Now: b\n1. d"));
}

#[tokio::test]
async fn a_range_takes_every_song_decoded_ahead() {
    let mut h = Harness::new();
    files(&h, &["d.mp3", "e.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"]).await;
    h.finish_current();
    let b = h.current_id();
    h.finish_current();
    let c = h.current_id();
    let c_stop = h.current_stop();
    assert_eq!(h.send("!queue remove 1..3"), None);
    assert!(c_stop.is_stopped());
    assert_eq!(h.control().skipped(), [b.0, c.0]);
    assert_eq!(h.playing(), Some("e"));
    assert!(h.queued().is_empty());
    assert_eq!(h.send("!queue"), reply("Now: a\n1. e"));
}

#[tokio::test]
async fn jump_to_the_second_song_decoded_ahead_skips_both_ends() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    h.finish_current();
    let c = h.current_id();
    let c_stop = h.current_stop();
    assert_eq!(h.send("!queue jump 2"), None);
    assert!(!c_stop.is_stopped());
    assert_eq!(h.control().min_stream_id, c.0);
    assert_eq!(h.send("!current"), reply("c (local file, 0:00)"));
    assert_eq!(h.send("!queue"), reply("Now: c\n1. d"));
}

#[tokio::test]
async fn jump_to_the_song_decoded_ahead_while_paused_plays_it() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    let b_stop = h.current_stop();
    h.send("!pause");
    assert_eq!(h.send("!queue jump 1"), None);
    assert!(!b_stop.is_stopped());
    assert!(!h.control().paused);
    assert_eq!(h.playing(), Some("b"));
    assert_eq!(h.send("!current"), reply("b (local file, 0:00)"));
}

#[tokio::test]
async fn removing_a_queued_song_keeps_the_one_decoded_ahead() {
    let mut h = Harness::new();
    files(&h, &["d.mp3"]);
    h.add(&["a.mp3", "b.mp3", "c.mp3", "d.mp3"]).await;
    h.finish_current();
    let b_stop = h.current_stop();
    assert_eq!(h.send("!queue remove 2"), None);
    assert_eq!(h.send("!queue remove last"), None);
    assert!(!b_stop.is_stopped());
    assert!(h.control().skipped().is_empty());
    assert_eq!(h.playing(), Some("b"));
    assert!(h.queued().is_empty());
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b"));
}

#[tokio::test]
async fn removing_a_decoded_song_when_nothing_decodes_keeps_the_end() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    let a = h.current_id();
    h.finish_current();
    let b = h.current_id();
    h.finish_current();
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b"));
    assert_eq!(h.send("!queue remove 1"), None);
    assert_eq!(h.control().skipped(), [b.0]);
    assert_eq!(h.send("!queue"), reply("Now: a\nthe queue is empty"));
    assert!(!h.is_idle());
    h.played(a);
    assert!(h.is_idle());
}

#[tokio::test]
async fn pages_count_the_song_decoded_ahead() {
    let mut h = Harness::with_page_size(1);
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.finish_current();
    assert_eq!(h.send("!queue"), reply("Now: a\n1. b\npage 1/2"));
    assert_eq!(h.send("!queue 2"), reply("Now: a\n2. c\npage 2/2"));
}

#[tokio::test]
async fn several_matches_count_the_song_decoded_ahead() {
    let mut h = Harness::new();
    files(&h, &["x lucky.mp3", "y lucky.mp3"]);
    h.add(&["a.mp3", "x lucky.mp3", "c.mp3", "y lucky.mp3"])
        .await;
    h.finish_current();
    assert_eq!(
        h.send("!queue remove lucky"),
        reply("2 songs match, remove one by its number: 1, 3")
    );
}
