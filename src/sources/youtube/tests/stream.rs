use std::{
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

use super::{BOT_CHECK, config, open_stream};
use crate::{
    audio::AudioInput,
    process::Stopper,
    sources::{
        tests::{fake_yt_dlp, logged, runs},
        youtube::{Clients, YoutubeError, open, open_with},
        yt_dlp::{StartTimeouts, use_start_timeouts},
    },
};

#[test]
fn open_streams_the_stdout_of_yt_dlp() {
    let (_dir, path) = fake_yt_dlp("printf audio-bytes");
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio-bytes");
}

#[test]
fn open_passes_the_url_after_double_dash() {
    let (_dir, path) = fake_yt_dlp(r#"for a; do printf '%s\n' "$a"; done"#);
    let mut text = String::new();
    open_stream(&path).read_to_string(&mut text).unwrap();
    let args: Vec<&str> = text.lines().collect();
    assert_eq!(
        &args[args.len() - 2..],
        ["--", "https://www.youtube.com/watch?v=5NV6Rdv1a3I"]
    );
}

#[test]
fn failed_yt_dlp_is_a_read_error() {
    let (dir, path) = fake_yt_dlp(&logged(
        "printf partial; echo 'ERROR: video unavailable' >&2; exit 1",
    ));
    let mut data = Vec::new();
    let err = open_stream(&path).read_to_end(&mut data).unwrap_err();
    assert_eq!(data, b"partial");
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn chatty_stderr_does_not_block_the_stream() {
    let (_dir, path) = fake_yt_dlp("head -c 1000000 /dev/zero >&2; printf done");
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"done");
}

#[test]
fn dropping_the_stream_kills_yt_dlp() {
    let (dir, path) = fake_yt_dlp(r#"echo $$ > "$(dirname "$0")/pid"; printf x; exec sleep 30"#);
    let mut reader = open_stream(&path);
    let mut byte = [0u8; 1];
    reader.read_exact(&mut byte).unwrap();
    let pid = fs::read_to_string(dir.path().join("pid")).unwrap();

    let start = Instant::now();
    drop(reader);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!Path::new(&format!("/proc/{}", pid.trim())).exists());
}

#[test]
fn missing_yt_dlp_cannot_be_opened() {
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let result = open(
        Path::new("/nonexistent/yt-dlp"),
        &config(),
        &id,
        None,
        &Stopper::new(),
    );
    assert!(matches!(result, Err(YoutubeError::Spawn(_))));
}

const FORBIDDEN: &str =
    "echo 'ERROR: unable to download video data: HTTP Error 403: Forbidden' >&2; exit 1";

fn preferred(run: &str) -> bool {
    run.contains("--extractor-args youtube:player_client=visionos")
}

#[test]
fn a_failure_before_any_audio_is_retried_with_the_preferred_clients() {
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"[ "$run" -ge 2 ] || {{ {FORBIDDEN}; }}; printf audio"#
    )));
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");

    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| preferred(run)), "{runs:?}");
}

#[test]
fn the_last_attempt_uses_the_default_clients() {
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"[ "$run" -ge 3 ] || {{ {FORBIDDEN}; }}; printf audio"#
    )));
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");

    let runs = runs(&dir);
    assert_eq!(runs.len(), 3);
    assert!(preferred(&runs[0]) && preferred(&runs[1]), "{runs:?}");
    assert!(!runs[2].contains("--extractor-args"));
}

#[test]
fn a_bot_check_is_retried_with_the_default_clients_at_once() {
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"[ "$run" -ge 2 ] || {{ {BOT_CHECK}; }}; printf audio"#
    )));
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");

    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(preferred(&runs[0]));
    assert!(!runs[1].contains("--extractor-args"));
}

#[test]
fn a_bot_check_on_the_last_attempt_tells_the_chat_what_helps() {
    let (dir, path) = fake_yt_dlp(&logged(BOT_CHECK));
    let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(err.to_string(), YoutubeError::BotCheck.to_string());
    assert_eq!(runs(&dir).len(), 3);
}

#[test]
fn a_bot_check_before_another_failure_is_not_told() {
    let (dir, path) = fake_yt_dlp(&logged(&format!(
        r#"[ "$run" -ge 3 ] || {{ {BOT_CHECK}; }}; {FORBIDDEN}"#
    )));
    let err = open_stream(&path).read_to_end(&mut Vec::new()).unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(runs(&dir).len(), 3);
}

#[test]
fn open_gives_up_after_three_attempts() {
    let (dir, path) = fake_yt_dlp(&logged("exit 1"));
    let mut data = Vec::new();
    let err = open_stream(&path).read_to_end(&mut data).unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert!(data.is_empty());
    assert_eq!(runs(&dir).len(), 3);
}

#[test]
#[ignore = "runs yt-dlp and needs the network"]
fn real_open_streams_audio() {
    crate::sources::yt_dlp::use_real_timeouts();
    let mut reader = open_stream(Path::new("yt-dlp"));
    let mut data = vec![0u8; 100_000];
    reader.read_exact(&mut data).unwrap();
    assert_eq!(&data[..4], [0x1A, 0x45, 0xDF, 0xA3]);
}

fn open_once(yt_dlp: &Path, clients: Clients) -> Box<dyn Read + Send> {
    let id = "5NV6Rdv1a3I".parse().unwrap();
    match open_with(yt_dlp, &config(), &id, clients, None, &Stopper::new()).unwrap() {
        AudioInput::Stream(reader) => reader,
        AudioInput::File(_) => panic!("expected a stream"),
    }
}

#[test]
fn open_with_tries_only_once() {
    let (dir, path) = fake_yt_dlp(&logged("exit 1"));
    let err = open_once(&path, Clients::Preferred)
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn open_with_uses_the_given_clients() {
    let (dir, path) = fake_yt_dlp(&logged("printf x"));
    open_once(&path, Clients::Preferred)
        .read_to_end(&mut Vec::new())
        .unwrap();
    open_once(&path, Clients::Default)
        .read_to_end(&mut Vec::new())
        .unwrap();
    let runs = runs(&dir);
    assert!(runs[0].contains("youtube:player_client=visionos"));
    assert!(!runs[1].contains("--extractor-args"));
}

#[test]
fn a_stopped_stream_ends_at_once_and_is_not_retried() {
    let (dir, yt_dlp) = fake_yt_dlp(
        r#"echo run >> "$(dirname "$0")/runs"
exec sleep 30"#,
    );
    let stop = Stopper::new();
    let id = "5NV6Rdv1a3I".parse().unwrap();
    let AudioInput::Stream(mut reader) = open(&yt_dlp, &config(), &id, None, &stop).unwrap() else {
        panic!("expected a stream");
    };
    let reading = std::thread::spawn(move || {
        let mut buf = [0u8; 16];
        reader.read(&mut buf)
    });
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    stop.stop();
    let read = reading.join().unwrap();
    assert_eq!(read.unwrap(), 0);
    assert!(start.elapsed() < Duration::from_secs(2));
    let runs = fs::read_to_string(dir.path().join("runs")).unwrap();
    assert_eq!(runs.lines().count(), 1, "{runs}");
}

#[test]
fn a_start_that_hangs_is_stopped_and_retried() {
    let (dir, path) = fake_yt_dlp(&logged(
        r#"[ "$run" -ge 2 ] || exec sleep 30; printf audio"#,
    ));
    let start = Instant::now();
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    let runs = runs(&dir);
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| preferred(run)), "{runs:?}");
    assert!(start.elapsed() >= Duration::from_millis(500));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_start_that_hangs_without_retries_fails() {
    let (dir, path) = fake_yt_dlp(&logged("exec sleep 30"));
    let err = open_once(&path, Clients::Default)
        .read_to_end(&mut Vec::new())
        .unwrap_err();
    assert!(err.to_string().contains("yt-dlp exited"), "{err}");
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn a_slow_start_within_the_limit_is_kept() {
    let (dir, path) = fake_yt_dlp(&logged("sleep 0.2; printf audio"));
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn a_pause_after_the_first_byte_is_not_a_hung_start() {
    let (dir, path) = fake_yt_dlp(&logged("printf a; sleep 1; printf b"));
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"ab");
    assert_eq!(runs(&dir).len(), 1);
}

#[test]
fn a_hang_of_the_preferred_clients_is_cut_sooner_than_one_of_the_defaults() {
    use_start_timeouts(StartTimeouts {
        usual: Duration::from_secs(3),
        quick: Duration::from_millis(200),
    });
    let (dir, path) = fake_yt_dlp(&logged(
        r#"case "$*" in *player_client=*) exec sleep 30 ;; esac; sleep 1; printf audio"#,
    ));
    let start = Instant::now();
    let mut data = Vec::new();
    open_stream(&path).read_to_end(&mut data).unwrap();
    assert_eq!(data, b"audio");
    assert_eq!(runs(&dir).len(), 3);
    assert!(
        start.elapsed() < Duration::from_millis(2500),
        "{:?}",
        start.elapsed()
    );
}
