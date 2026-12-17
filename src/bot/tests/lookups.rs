use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use super::harness::{Harness, on_channel, reply};
use crate::{audio::AudioInput, config::SourceKind, teamspeak::ReplyTo};

const SCRIPT: &str = r#"
for arg; do target=$arg; done
phrase=${target#ytsearch5:}
dir=$(dirname "$0")
case $phrase in
    slow*) sleep 1 ;;
    hang*) echo $$ > "$dir/hang.pid"; exec sleep 30 ;;
    fail*) echo "ERROR: [youtube] something went wrong" >&2; exit 1 ;;
esac
printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "%s"}' "$phrase"
"#;

fn harness() -> Harness {
    Harness::with_yt_dlp(SCRIPT)
}

pub(super) async fn wait_for(path: &Path) -> String {
    let start = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && !text.is_empty()
        {
            return text.trim().to_owned();
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{path:?} never appeared"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(super) fn is_running(pid: &str) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat
            .rsplit(") ")
            .next()
            .is_some_and(|rest| !rest.starts_with('Z')),
        Err(_) => false,
    }
}

#[tokio::test]
async fn commands_answer_while_a_lookup_runs() {
    let mut h = harness();
    let start = Instant::now();
    assert_eq!(h.send("!play slow"), None);
    assert!(h.send("!queue").is_some());
    assert!(start.elapsed() < Duration::from_millis(500));
    assert!(h.is_idle());

    h.settle().await;
    assert_eq!(h.playing(), Some("slow"));
}

#[tokio::test]
async fn track_end_during_a_lookup_starts_the_next_track() {
    let mut h = harness();
    for name in ["a.mp3", "b.mp3"] {
        assert_eq!(h.send(&format!("!play --source local {name}")), None);
    }
    h.settle().await;
    assert_eq!(h.send("!play slow"), None);

    h.finish_current();
    assert_eq!(h.playing(), Some("b"));
    assert!(h.queued().is_empty());

    h.settle().await;
    assert_eq!(h.queued(), ["slow"]);
}

#[tokio::test]
async fn tracks_keep_the_order_of_the_commands() {
    let mut h = harness();
    assert_eq!(h.send("!play slow one"), None);
    assert_eq!(h.send("!play fast"), None);

    h.next_lookup().await;
    assert!(h.is_idle());
    assert!(h.queued().is_empty());

    h.next_lookup().await;
    assert_eq!(h.playing(), Some("slow one"));
    assert_eq!(h.queued(), ["fast"]);
}

#[tokio::test]
async fn failed_lookup_does_not_hold_back_the_next_one() {
    let mut h = harness();
    assert_eq!(h.send("!play fail"), None);
    assert_eq!(h.send("!play fast"), None);
    h.settle().await;

    assert_eq!(h.playing(), Some("fast"));
    let outbox = h.outbox();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].0, ReplyTo::Channel);
}

#[tokio::test]
async fn lookup_error_goes_to_the_sender() {
    let mut h = harness();
    let sender = ReplyTo::Client(7);
    assert_eq!(h.send_from(sender, "!play fail"), None);
    h.settle().await;

    let outbox = h.outbox();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].0, sender);
    assert!(h.is_idle());
}

#[tokio::test]
async fn queue_clear_cancels_lookups_and_kills_yt_dlp() {
    let mut h = harness();
    assert_eq!(h.send("!play hang"), None);
    let pid_file = h.scripts.as_ref().unwrap().path().join("hang.pid");
    let pid = wait_for(&pid_file).await;
    assert!(is_running(&pid));

    assert_eq!(h.send("!queue clear"), None);
    tokio::time::timeout(Duration::from_secs(2), h.settle())
        .await
        .expect("the lookup was not cancelled");

    let start = Instant::now();
    while is_running(&pid) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "yt-dlp still runs"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(h.is_idle());
    assert!(h.queued().is_empty());
    assert!(h.outbox().is_empty());
}

const COUNTING: &str = r#"
for arg; do target=$arg; done
phrase=${target#ytsearch5:}
dir=$(dirname "$0")
mkdir "$dir/running.$phrase"
others=$(ls -d "$dir"/running.* | wc -l)
echo "$others" >> "$dir/at_once"
sleep 0.2
rmdir "$dir/running.$phrase"
printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "%s"}' "$phrase"
"#;

async fn most_at_once(parallel: usize) -> usize {
    let mut h = Harness::with_yt_dlp_and(COUNTING, |config| {
        config.sources.max_parallel_lookups = parallel.try_into().unwrap();
    });
    for name in ["one", "two", "three", "four"] {
        assert_eq!(h.send(&format!("!play {name}")), None);
    }
    h.settle().await;
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two", "three", "four"]);
    let log = h.scripts.as_ref().unwrap().path().join("at_once");
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| line.trim().parse::<usize>().unwrap())
        .max()
        .unwrap()
}

#[tokio::test]
async fn lookups_wait_for_a_free_slot() {
    assert_eq!(most_at_once(1).await, 1);
    assert!(most_at_once(2).await <= 2);
}

#[tokio::test]
async fn enough_slots_run_lookups_together() {
    assert!(most_at_once(4).await > 1);
}

fn local_by_default() -> Harness {
    Harness::with_yt_dlp_and(SCRIPT, |config| config.sources.default = SourceKind::Local)
}

#[tokio::test]
async fn a_youtube_link_plays_from_youtube_whatever_the_default() {
    let mut h = local_by_default();
    let outbox = h
        .add_outbox("!play https://www.youtube.com/watch?v=aaaaaaaaaaa")
        .await;
    assert!(outbox.is_empty(), "{outbox:?}");
    assert!(h.playing().is_some());
}

#[tokio::test]
async fn a_youtube_link_without_a_scheme_plays_from_youtube_too() {
    let mut h = local_by_default();
    let outbox = h.add_outbox("!play youtu.be/aaaaaaaaaaa").await;
    assert!(outbox.is_empty(), "{outbox:?}");
    assert!(h.playing().is_some());
}

#[tokio::test]
async fn a_phrase_still_goes_to_the_default_source() {
    let mut h = local_by_default();
    let outbox = h.add_outbox("!play a.mp3").await;
    assert!(outbox.is_empty(), "{outbox:?}");
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn a_link_with_a_flag_is_refused_before_a_lookup() {
    let mut h = local_by_default();
    assert_eq!(
        h.send("!play --source local https://www.youtube.com/watch?v=aaaaaaaaaaa"),
        reply("flags are only for search phrases, add a link without them")
    );
    assert!(h.bot.pending.is_empty());
}

#[tokio::test]
async fn the_local_source_has_no_albums_or_playlists() {
    let mut h = local_by_default();
    for text in ["!play --album abba gold", "!play --playlist summer hits"] {
        assert_eq!(
            h.add_outbox(text).await,
            on_channel("the local source has no albums or playlists yet"),
            "{text}"
        );
    }
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_link_from_an_unknown_service_goes_to_the_radio() {
    let mut h = local_by_default();
    for text in [
        "!play http://127.0.0.1:8000/stream",
        "!play https://localhost/stream?token=abc",
        "!play http://[::1]/stream",
        "!play http://192.168.1.1/",
    ] {
        assert_eq!(
            h.add_outbox(text).await,
            on_channel("this link points to a private network"),
            "{text}"
        );
    }
    assert!(h.is_idle());
}

const ALBUM: &str = r#"
for arg; do target=$arg; done
case $target in
    *search*) printf '{"_type": "playlist", "entries": [{"id": "MPREb_K8qWMWVqXGi"}]}' ;;
    *) printf '{"_type": "playlist", "id": "OLAK5uy_kNhM2yaBTOVwrcZJepB1C9P3-n5_Sfy5c", "title": "Album - Discovery", "playlist_count": 2, "entries": [{"id": "aaaaaaaaaaa", "title": "One More Time", "channel": "Daft Punk"}, {"id": "bbbbbbbbbbb", "title": "Aerodynamic", "channel": "Daft Punk"}]}' ;;
esac
"#;

#[tokio::test]
async fn an_album_search_adds_the_album() {
    let mut h = Harness::with_yt_dlp(ALBUM);
    assert_eq!(
        h.add_outbox("!play --album discovery").await,
        on_channel("added 2 songs from Discovery")
    );
    assert_eq!(
        h.send("!current").as_deref(),
        Some(
            "Daft Punk - One More Time ([url=https://www.youtube.com/watch?v=aaaaaaaaaaa]YouTube[/url], 0:00)"
        )
    );
    assert_eq!(h.queued().len(), 1);
}

#[tokio::test]
async fn a_panicked_lookup_is_told_and_does_not_hold_back_the_next() {
    let mut h = Harness::new();
    h.bot.start_lookup(
        async { panic!("a bug in a lookup") },
        ReplyTo::Channel,
        None,
    );
    assert_eq!(h.send("!play a.mp3"), None);
    h.settle().await;
    assert_eq!(h.outbox(), on_channel("the lookup failed"));
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn a_bot_waits_for_at_most_ten_lookups() {
    let mut h = harness();
    let taken = h.take_lookup_slots().await;
    for n in 0..10 {
        assert_eq!(h.send(&format!("!play song {n}")), None);
    }
    assert_eq!(
        h.send("!play one more"),
        reply("too many songs are being looked up, try again in a moment")
    );

    drop(taken);
    h.settle().await;
    assert_eq!(h.playing(), Some("song 0"));
    assert_eq!(h.queued().len(), 9);
    assert_eq!(h.send("!play one more"), None);
}

const LINK_THEN_STREAM: &str = r#"d="$(dirname "$0")"; echo "$*" >> "$d/runs"
case "$*" in
    *--load-info-json*) cat > /dev/null; printf audio ;;
    *) printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "Song", "duration": 200, "live_status": "not_live", "formats": [{"format_id": "251"}]}' ;;
esac
"#;

#[tokio::test]
async fn a_youtube_link_plays_from_its_lookup() {
    let mut h = Harness::with_yt_dlp(LINK_THEN_STREAM);
    h.keep_inputs();
    h.add(&["https://www.youtube.com/watch?v=aaaaaaaaaaa"])
        .await;
    let AudioInput::Stream(mut input) = h.take_input() else {
        panic!("a video is a stream");
    };
    let audio = tokio::task::spawn_blocking(move || {
        let mut audio = Vec::new();
        std::io::Read::read_to_end(&mut input, &mut audio).unwrap();
        audio
    })
    .await
    .unwrap();
    assert_eq!(audio, b"audio");
    let runs = fs::read_to_string(h.scripts.as_ref().unwrap().path().join("runs")).unwrap();
    let runs: Vec<&str> = runs.lines().collect();
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert!(runs[1].contains("--load-info-json -"), "{runs:?}");
}

#[tokio::test]
async fn a_soundcloud_phrase_with_only_previews_is_told_why() {
    let mut h = Harness::with_yt_dlp(
        r#"printf '{"kind": "checked", "id": "11", "title": "Preview", "duration": 30, "formats": ["hls_mp3_1_0_preview"]}\n'
echo 'ERROR: [soundcloud] 11: Requested format is not available' >&2
exit 1"#,
    );
    assert_eq!(
        h.add_outbox("!play --source soundcloud get lucky").await,
        on_channel("only a 30-second preview of this track is available")
    );
}
