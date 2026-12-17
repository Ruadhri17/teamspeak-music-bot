use std::{num::NonZeroUsize, time::Duration};

use super::{
    harness::{Harness, author, on_channel, reply, user},
    lookups::wait_for,
    parts::assert_stopped,
};
use crate::{
    bot::searches::RESULTS_KEPT,
    chat,
    config::SourceKind,
    permissions::Role,
    teamspeak::{Author, ReplyTo},
};

const SCRIPT: &str = r#"
for arg; do target=$arg; done
dir=$(dirname "$0")
entry() {
    printf '{"_type": "url", "id": "%s", "title": "%s"%s}' "$1" "$2" "$3"
}
list() {
    printf '{"_type": "playlist", "id": "x", "title": "x", "entries": [%s]}' "$1"
}
case $target in
    ytsearch5:hang*) echo $$ > "$dir/hang.pid"; exec sleep 30 ;;
    ytsearch5:fail*) echo "ERROR: [youtube] something went wrong" >&2; exit 1 ;;
    ytsearch5:none*) list "" ;;
    ytsearch5:single*) list "$(entry ccccccccccc single)" ;;
    ytsearch5:broken*) list "$(entry fffffffffff broken), $(entry aaaaaaaaaaa fine)" ;;
    ytsearch10:*)
        entries=""
        for n in 1 2 3 4 5 6 7 8 9 10; do
            entries="$entries${entries:+, }$(entry aaaaaaaaaaa "song $n" ', "channel": "東東東東東東東東東東東東東東東東東東東東東東東東東東東東東東", "duration": 10801')"
        done
        list "$entries"
        ;;
    ytsearch5:tricky*) list "$(entry aaaaaaaaaaa '[b]loud[/b]' ', "channel": "[url]x[/url]"')" ;;
    ytsearch5:*)
        phrase=${target#ytsearch5:}
        list "$(entry aaaaaaaaaaa "$phrase one" ', "channel": "Band", "duration": 249'), $(entry bbbbbbbbbbb "$phrase two")"
        ;;
    *music.youtube.com/search*) list "$(entry MPREb_aaaaaaaaaaa ''), $(entry MPREb_bbbbbbbbbbb '')" ;;
    *browse/*)
        for arg; do
            case $arg in
                *browse/MPREb_aaaaaaaaaaa) printf '{"_type": "playlist", "id": "OLAK5uy_aaaaaaaaaaa", "title": "Album - First", "playlist_count": 13, "entries": [%s]}\n' "$(entry ddddddddddd one ', "channel": "Band - Topic"')" ;;
                *browse/MPREb_bbbbbbbbbbb) printf '{"_type": "playlist", "id": "OLAK5uy_bbbbbbbbbbb", "title": "Single - Second", "playlist_count": 1, "entries": []}\n' ;;
            esac
        done
        ;;
    *youtube.com/results*cut*) list "$(entry PLccccccccccc Cut)" ;;
    *list=PLccccccccccc)
        case "$*" in
            *"--playlist-items 1:"*) printf '{"_type": "playlist", "id": "PLccccccccccc", "title": "Cut", "playlist_count": 150, "entries": [%s]}' "$(entry ddddddddddd one)" ;;
            *) echo "ERROR: [youtube] something went wrong" >&2; exit 1 ;;
        esac
        ;;
    *youtube.com/results*long*) list "$(entry PLbbbbbbbbbbb Long)" ;;
    *list=PLbbbbbbbbbbb)
        for a; do [ "$p" = --playlist-items ] && items=$a; p=$a; done
        case $items in
            1:*) first="$(entry ddddddddddd one)" ;;
            *) first="$(entry eeeeeeeeeee two)" ;;
        esac
        printf '{"_type": "playlist", "id": "PLbbbbbbbbbbb", "title": "Long", "playlist_count": 150, "entries": [%s]}' "$first"
        ;;
    *youtube.com/results*) list "$(entry RDCLAK5uy_aaaaaaaaaaa Mix), $(entry PLaaaaaaaaaaa Evening ', "channel": "Someone"')" ;;
    *list=OLAK5uy_aaaaaaaaaaa) printf '{"_type": "playlist", "id": "OLAK5uy_aaaaaaaaaaa", "title": "Album - First", "playlist_count": 2, "entries": [%s, %s]}' "$(entry ddddddddddd one ', "channel": "Band"')" "$(entry eeeeeeeeeee two ', "channel": "Band"')" ;;
    *list=PLaaaaaaaaaaa) printf '{"_type": "playlist", "id": "PLaaaaaaaaaaa", "title": "Evening", "playlist_count": 1, "entries": [%s]}' "$(entry ddddddddddd one)" ;;
    *v=fffffffffff) echo "ERROR: [youtube] fffffffffff: Video unavailable" >&2; exit 1 ;;
    *v=*) printf '{"_type": "video", "id": "%s", "title": "video %s"}' "${target#*v=}" "${target#*v=}" ;;
esac
"#;

const LISTED: &str =
    "1. daft punk one (Band, 4:09)\n2. daft punk two\nadd one to the queue with !pick <number>";

fn harness() -> Harness {
    Harness::with_yt_dlp(SCRIPT)
}

async fn search(h: &mut Harness, text: &str) -> Vec<(ReplyTo, String)> {
    assert_eq!(h.send(text), None);
    h.settle_searches().await;
    h.outbox()
}

#[tokio::test]
async fn a_search_lists_the_results_and_a_pick_queues_one() {
    let mut h = harness();
    assert_eq!(
        search(&mut h, "!search daft punk").await,
        on_channel(LISTED)
    );

    assert_eq!(h.add_outbox("!pick 2").await, []);
    assert_eq!(h.playing(), Some("video bbbbbbbbbbb"));
    assert_eq!(
        h.send("!pick 1"),
        reply("no search results, use !search first")
    );
}

#[tokio::test]
async fn the_results_go_where_the_search_came_from() {
    let mut h = harness();
    assert_eq!(h.send_from(ReplyTo::Client(1), "!search daft punk"), None);
    h.settle_searches().await;
    assert_eq!(h.outbox(), [(ReplyTo::Client(1), LISTED.to_owned())]);
}

#[tokio::test]
async fn each_sender_picks_from_their_own_results() {
    let mut h = harness();
    let other = user(2);
    assert_eq!(h.send("!search daft punk"), None);
    assert_eq!(h.send_as(ReplyTo::Channel, &other, "!search single"), None);
    h.settle_searches().await;
    h.outbox();

    assert_eq!(
        h.send_as(ReplyTo::Channel, &other, "!pick 2"),
        reply("no result 2, the search found 1")
    );
    assert_eq!(h.add_outbox("!pick 2").await, []);
    assert_eq!(h.playing(), Some("video bbbbbbbbbbb"));
    assert_eq!(h.send_as(ReplyTo::Channel, &other, "!pick 1"), None);
    h.settle().await;
    assert_eq!(h.queued(), ["video ccccccccccc"]);
}

#[tokio::test]
async fn a_newer_search_replaces_the_one_still_running() {
    let mut h = harness();
    assert_eq!(h.send("!search hang"), None);
    let pid = wait_for(&h.scripts.as_ref().unwrap().path().join("hang.pid")).await;
    assert_eq!(h.send("!search daft punk"), None);
    assert_stopped(&pid).await;
    h.settle_searches().await;
    assert_eq!(h.outbox(), on_channel(LISTED));
    assert!(h.bot.running_searches.is_empty());
}

#[tokio::test]
async fn a_newer_search_forgets_the_older_results() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    assert_eq!(h.send("!search single"), None);
    assert_eq!(
        h.send("!pick 1"),
        reply("your search is still running, pick when its results come")
    );
    h.settle_searches().await;
    h.outbox();
    assert_eq!(h.send("!pick 2"), reply("no result 2, the search found 1"));
}

#[tokio::test]
async fn results_are_forgotten_after_five_minutes() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    let results = h.bot.results.get_mut("uid1").unwrap();
    results.made -= RESULTS_KEPT;
    assert_eq!(
        h.send("!pick 1"),
        reply("no search results, use !search first")
    );
    assert!(h.bot.results.is_empty());
}

#[tokio::test]
async fn results_are_kept_just_short_of_five_minutes() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    let results = h.bot.results.get_mut("uid1").unwrap();
    results.made -= RESULTS_KEPT - Duration::from_secs(1);
    assert_eq!(h.add_outbox("!pick 1").await, []);
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));
}

#[tokio::test]
async fn a_pick_that_does_not_play_keeps_the_results() {
    let mut h = harness();
    search(&mut h, "!search broken").await;
    assert_eq!(
        h.add_outbox("!pick 1").await,
        on_channel("YouTube lookup failed")
    );
    assert!(h.is_idle());

    assert_eq!(h.add_outbox("!pick 2").await, []);
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));
}

#[tokio::test]
async fn a_pick_needs_a_search_first() {
    let mut h = harness();
    assert_eq!(
        h.send("!pick 1"),
        reply("no search results, use !search first")
    );
}

#[tokio::test]
async fn a_search_that_finds_nothing_or_fails_keeps_nothing() {
    let mut h = harness();
    for (text, told) in [
        ("!search none", "nothing found on YouTube"),
        ("!search fail", "YouTube lookup failed"),
    ] {
        assert_eq!(search(&mut h, text).await, on_channel(told));
        assert!(h.bot.results.is_empty());
    }
}

#[tokio::test]
async fn a_search_on_twitch_is_refused() {
    let mut h = harness();
    assert_eq!(
        h.send("!search --source twitch daft punk"),
        reply("!search looks only on YouTube, on SoundCloud and for radio stations")
    );
    assert!(h.bot.searches.is_empty());
}

#[tokio::test]
async fn a_sender_the_server_did_not_name_cannot_search() {
    let mut h = harness();
    let unnamed = Author {
        uid: None,
        ..author(1, Role::User, true)
    };
    let refused = reply("the server did not say who you are, so your results cannot be kept");
    assert_eq!(
        h.send_as(ReplyTo::Channel, &unnamed, "!search daft punk"),
        refused
    );
    assert_eq!(h.send_as(ReplyTo::Channel, &unnamed, "!pick 1"), refused);
    assert!(h.bot.searches.is_empty());
}

#[tokio::test]
async fn a_newer_search_made_during_a_pick_is_kept() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    assert_eq!(h.send("!pick 1"), None);
    assert_eq!(h.send("!search single"), None);
    h.settle_searches().await;
    h.settle().await;
    h.outbox();
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));

    assert_eq!(h.add_outbox("!pick 1").await, []);
    assert_eq!(h.queued(), ["video ccccccccccc"]);
}

#[tokio::test]
async fn a_pick_into_a_full_queue_is_refused_and_keeps_the_results() {
    let mut h = Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.queue.max_len = NonZeroUsize::new(1);
    });
    h.add(&["--source local a.mp3", "--source local b.mp3"])
        .await;
    search(&mut h, "!search daft punk").await;
    assert_eq!(h.send("!pick 1"), reply("the queue is full (1 songs)"));
    assert!(h.bot.results.contains_key("uid1"));
}

#[tokio::test]
async fn names_from_the_search_are_escaped() {
    let mut h = harness();
    assert_eq!(
        search(&mut h, "!search tricky").await,
        on_channel(
            "1. \\[b\\]loud\\[/b\\] (\\[url\\]x\\[/url\\])\nadd one to the queue with !pick <number>"
        )
    );
}

#[tokio::test]
async fn a_search_that_ended_before_a_newer_one_is_not_listed() {
    let mut h = harness();
    assert_eq!(h.send("!search daft punk"), None);
    let start = std::time::Instant::now();
    while !h.bot.running_searches["uid1"].task.is_finished() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the search never ended"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(h.send("!search single"), None);
    h.settle_searches().await;
    assert_eq!(
        h.outbox(),
        on_channel("1. single\nadd one to the queue with !pick <number>")
    );
    assert_eq!(h.send("!pick 2"), reply("no result 2, the search found 1"));
}

#[tokio::test]
async fn a_pick_the_queue_fills_up_before_keeps_the_results() {
    let mut h = Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.queue.max_len = NonZeroUsize::new(1);
    });
    h.add(&["--source local a.mp3"]).await;
    search(&mut h, "!search daft punk").await;
    assert_eq!(h.send("!play --source local b.mp3"), None);
    assert_eq!(h.send("!pick 1"), None);
    h.settle().await;
    assert_eq!(h.outbox(), on_channel("the queue is full (1 songs)"));
    assert_eq!(h.queued(), ["b"]);
    assert!(h.bot.results.contains_key("uid1"));
}

#[tokio::test]
async fn a_pick_while_the_search_runs_says_so() {
    let mut h = harness();
    assert_eq!(h.send("!search daft punk"), None);
    assert_eq!(
        h.send("!pick 1"),
        reply("your search is still running, pick when its results come")
    );
    h.settle_searches().await;
    assert_eq!(h.outbox(), on_channel(LISTED));
}

#[tokio::test]
async fn a_source_that_cannot_be_searched_keeps_the_results() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    let refused = reply("!search looks only on YouTube, on SoundCloud and for radio stations");
    assert_eq!(h.send("!search --source local daft punk"), refused);
    assert!(h.bot.searches.is_empty());
    assert_eq!(h.add_outbox("!pick 1").await, []);
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));
}

#[tokio::test]
async fn a_default_source_that_cannot_be_searched_is_refused_at_once() {
    let mut h = Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.sources.default = SourceKind::Local;
    });
    assert_eq!(
        h.send("!search daft punk"),
        reply("!search looks only on YouTube, on SoundCloud and for radio stations")
    );
    assert!(h.bot.searches.is_empty());
}

#[tokio::test]
async fn a_second_pick_waits_for_the_first() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    assert_eq!(h.send("!pick 1"), None);
    assert_eq!(
        h.send("!pick 1"),
        reply("your last pick is still being added")
    );
    h.settle().await;
    assert_eq!(h.outbox(), []);
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn a_second_pick_after_a_failed_one_is_taken() {
    let mut h = harness();
    search(&mut h, "!search broken").await;
    assert_eq!(h.send("!pick 1"), None);
    h.settle().await;
    h.outbox();
    assert_eq!(h.send("!pick 2"), None);
    h.settle().await;
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));
}

#[tokio::test]
async fn ten_results_with_long_uploaders_all_fit() {
    let mut h = Harness::with_yt_dlp_and(SCRIPT, |config| {
        config.sources.search_results = NonZeroUsize::new(10).unwrap();
    });
    let told = search(&mut h, "!search many").await;
    let [(ReplyTo::Channel, text)] = told.as_slice() else {
        panic!("{told:?}");
    };
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 11, "{text}");
    for (line, number) in lines.iter().zip(1..=10) {
        assert!(
            line.starts_with(&format!("{number}. song {number} (")),
            "{text}"
        );
    }
    assert!(text.len() <= chat::MAX_MESSAGE_LEN);
}

#[tokio::test]
async fn a_pick_of_another_sender_does_not_wait() {
    let mut h = harness();
    let other = user(2);
    assert_eq!(h.send("!search daft punk"), None);
    assert_eq!(h.send_as(ReplyTo::Channel, &other, "!search single"), None);
    h.settle_searches().await;
    h.outbox();
    assert_eq!(h.send("!pick 1"), None);
    assert_eq!(h.send_as(ReplyTo::Channel, &other, "!pick 1"), None);
    h.settle().await;
    assert_eq!(h.playing(), Some("video aaaaaaaaaaa"));
    assert_eq!(h.queued(), ["video ccccccccccc"]);
}

#[tokio::test]
async fn a_search_that_panics_is_told() {
    let mut h = harness();
    h.bot
        .start_search("uid1".to_owned(), ReplyTo::Channel, async {
            panic!("a bug in a search")
        });
    h.settle_searches().await;
    assert_eq!(h.outbox(), on_channel("the search failed"));
    assert!(h.bot.running_searches.is_empty());
}

#[tokio::test]
async fn a_search_takes_a_lookup_slot() {
    let mut h = harness();
    let free = h.bot.lookup_slots.available_permits();
    assert_eq!(h.send("!search hang"), None);
    wait_for(&h.scripts.as_ref().unwrap().path().join("hang.pid")).await;
    assert_eq!(h.bot.lookup_slots.available_permits(), free - 1);
}

#[tokio::test]
async fn a_search_of_another_sender_is_not_yours() {
    let mut h = harness();
    assert_eq!(h.send("!search daft punk"), None);
    assert_eq!(
        h.send_as(ReplyTo::Channel, &user(2), "!pick 1"),
        reply("no search results, use !search first")
    );
}

#[tokio::test]
async fn an_album_search_lists_the_albums_and_a_pick_queues_all_its_songs() {
    let mut h = harness();
    assert_eq!(
        search(&mut h, "!search --album first").await,
        on_channel(
            "1. First (Band, 13 songs)\n2. Second (1 song)\nadd one to the queue with !pick <number>"
        )
    );
    assert_eq!(
        h.add_outbox("!pick 1").await,
        on_channel("added 2 songs from First")
    );
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two"]);
    assert_eq!(
        h.send("!pick 2"),
        reply("no search results, use !search first")
    );
}

#[tokio::test]
async fn a_playlist_search_lists_the_playlists_without_mixes() {
    let mut h = harness();
    assert_eq!(
        search(&mut h, "!search --playlist evening").await,
        on_channel("1. Evening (Someone)\nadd one to the queue with !pick <number>")
    );
    assert_eq!(
        h.add_outbox("!pick 1").await,
        on_channel("added 1 song from Evening")
    );
    assert_eq!(h.playing(), Some("one"));
}

#[tokio::test]
async fn a_picked_long_playlist_is_queued_in_two_parts() {
    let mut h = harness();
    search(&mut h, "!search --playlist long").await;
    assert_eq!(
        h.add_outbox("!pick 1").await,
        on_channel("added 2 of 150 songs from Long")
    );
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two"]);
}

#[tokio::test]
async fn a_long_playlist_found_by_a_phrase_is_queued_in_two_parts() {
    let mut h = harness();
    assert_eq!(
        h.add_outbox("!play --playlist long").await,
        on_channel("added 2 of 150 songs from Long")
    );
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two"]);
}

#[tokio::test]
async fn a_pick_whose_rest_fails_still_uses_up_the_results() {
    let mut h = harness();
    search(&mut h, "!search --playlist cut").await;
    assert_eq!(
        h.add_outbox("!pick 1").await,
        on_channel("added 1 of 150 songs from Cut, YouTube lookup failed")
    );
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(
        h.send("!pick 1"),
        reply("no search results, use !search first")
    );
}

#[tokio::test]
async fn albums_and_playlists_are_searched_only_on_youtube_and_keep_the_results() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    for text in [
        "!search --source soundcloud --album x",
        "!search --source radio --playlist x",
    ] {
        assert_eq!(
            h.send(text),
            reply("!search finds albums and playlists only on YouTube")
        );
    }
    assert_eq!(
        h.send("!search --source local --album x"),
        reply("!search looks only on YouTube, on SoundCloud and for radio stations")
    );
    assert_eq!(h.add_outbox("!pick 2").await, []);
    assert_eq!(h.playing(), Some("video bbbbbbbbbbb"));
}

#[tokio::test]
async fn a_pick_is_refused_while_the_bot_waits_for_ten_lookups() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    let _taken = h.take_lookup_slots().await;
    for n in 0..10 {
        assert_eq!(h.send(&format!("!play song {n}")), None);
    }
    assert_eq!(
        h.send("!pick 1"),
        reply("too many songs are being looked up, try again in a moment")
    );
    assert!(h.bot.results.contains_key("uid1"));
}

#[tokio::test]
async fn picks_and_plays_count_together_toward_the_ten_lookups() {
    let mut h = harness();
    search(&mut h, "!search daft punk").await;
    let _taken = h.take_lookup_slots().await;
    for n in 0..9 {
        assert_eq!(h.send(&format!("!play song {n}")), None);
    }
    assert_eq!(h.send("!pick 1"), None);
    assert_eq!(
        h.send("!play one more"),
        reply("too many songs are being looked up, try again in a moment")
    );
}
