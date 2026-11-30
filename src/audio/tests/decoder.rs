use std::{
    fs::File,
    io::Read,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use tempfile::TempDir;

use crate::audio::{
    AudioError, AudioInput, FRAME_SAMPLES,
    decoder::{Decoder, read_tail, read_tail_with},
};

fn sine(dir: &TempDir, seconds: u32) -> AudioInput {
    let path = dir.path().join("sine.wav");
    let status = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .arg(&path)
        .status()
        .expect("ffmpeg is installed");
    assert!(status.success());
    AudioInput::File(File::open(path).unwrap())
}

fn count_frames(decoder: &mut Decoder) -> usize {
    std::iter::from_fn(|| decoder.read_frame().unwrap()).count()
}

#[test]
fn decodes_two_seconds_into_about_a_hundred_frames() {
    let dir = tempfile::tempdir().unwrap();
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), sine(&dir, 2)).unwrap();
    let frames = count_frames(&mut decoder);
    assert!((99..=101).contains(&frames), "{frames} frames");
}

#[test]
fn frames_contain_sound() {
    let dir = tempfile::tempdir().unwrap();
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), sine(&dir, 1)).unwrap();
    let frame = decoder.read_frame().unwrap().unwrap();
    assert_eq!(frame.len(), FRAME_SAMPLES);
    assert!(frame.iter().any(|sample| sample.abs() > 0.01));
    assert!(frame.iter().all(|sample| sample.abs() <= 1.0));
}

#[test]
fn invalid_input_gives_no_frames_and_an_ffmpeg_error() {
    let input: AudioInput = AudioInput::Stream(Box::new(&b"this is not audio"[..]));
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), input).unwrap();
    assert_eq!(count_frames(&mut decoder), 0);
    match decoder.finish() {
        Err(AudioError::Ffmpeg { status, stderr }) => {
            assert!(!status.success());
            assert!(!stderr.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn whole_track_finishes_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), sine(&dir, 1)).unwrap();
    count_frames(&mut decoder);
    assert!(decoder.finish().is_ok());
}

#[test]
fn input_read_error_is_reported() {
    let input: AudioInput = AudioInput::Stream(Box::new(FailingReader));
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), input).unwrap();
    count_frames(&mut decoder);
    assert!(matches!(decoder.finish(), Err(AudioError::Input(_))));
}

struct FailingReader;

impl std::io::Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("connection reset"))
    }
}

#[test]
fn dropping_mid_track_stops_ffmpeg() {
    let dir = tempfile::tempdir().unwrap();
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), sine(&dir, 30)).unwrap();
    decoder.read_frame().unwrap().unwrap();
    drop(decoder);
}

#[test]
fn missing_ffmpeg_is_an_error() {
    let input = AudioInput::Stream(Box::new(&b""[..]));
    assert!(Decoder::spawn(Path::new("/nonexistent/ffmpeg"), input).is_err());
}

fn m4a_with_index_last(dir: &TempDir, seconds: u32) -> std::path::PathBuf {
    let path = dir.path().join("sine.m4a");
    let status = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .arg(format!("sine=frequency=440:duration={seconds}"))
        .args(["-c:a", "aac"])
        .arg(&path)
        .status()
        .expect("ffmpeg is installed");
    assert!(status.success());
    path
}

#[test]
fn m4a_file_with_index_last_decodes_fully() {
    let dir = tempfile::tempdir().unwrap();
    let path = m4a_with_index_last(&dir, 10);
    let input = AudioInput::File(File::open(path).unwrap());
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), input).unwrap();
    let frames = count_frames(&mut decoder);
    assert!((499..=501).contains(&frames), "{frames} frames");
    assert!(decoder.finish().is_ok());
}

#[test]
fn m4a_stream_with_index_last_is_an_ffmpeg_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = m4a_with_index_last(&dir, 10);
    let input = AudioInput::Stream(Box::new(File::open(path).unwrap()));
    let mut decoder = Decoder::spawn(Path::new("ffmpeg"), input).unwrap();
    assert_eq!(count_frames(&mut decoder), 0);
    assert!(matches!(decoder.finish(), Err(AudioError::Ffmpeg { .. })));
}

struct Endless(Arc<AtomicBool>);

impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        buf.fill(0);
        Ok(buf.len())
    }
}

impl Drop for Endless {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn close_returns_once_the_input_is_let_go() {
    let dropped = Arc::new(AtomicBool::new(false));
    let input = AudioInput::Stream(Box::new(Endless(dropped.clone())));
    let decoder = Decoder::spawn(Path::new("ffmpeg"), input).unwrap();
    decoder.close();
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn each_line_is_mapped_before_the_tail_is_cut() {
    let text = format!(
        "{}hunter2-very-secret\n{}\n",
        "x".repeat(100),
        "y".repeat(2040)
    );
    let plain = read_tail(&mut text.as_bytes());
    assert!(plain.contains("secret"), "{plain}");
    let mapped = read_tail_with(&mut text.as_bytes(), |line| {
        line.replace("hunter2-very-secret", "[REDACTED]")
    });
    assert!(!mapped.contains("secret"), "{mapped}");
    assert!(mapped.ends_with(&"y".repeat(2040)), "{mapped}");
    assert!(mapped.len() <= 2048);
}

#[test]
fn a_line_too_long_is_left_out_whole() {
    let text = format!("start\n{}hunter2-very-secret\nend\n", "x".repeat(10_000));
    let mut seen = Vec::new();
    let tail = read_tail_with(&mut text.as_bytes(), |line| {
        seen.push(line.len());
        line.to_owned()
    });
    assert_eq!(
        tail,
        "start\n[a line too long for the log was left out]\nend"
    );
    assert!(seen.iter().all(|len| *len < 100), "{seen:?}");
}

#[test]
fn the_tail_is_cut_between_characters() {
    for extra in 0..4 {
        let text = format!("{}{}\n", "x".repeat(extra), "ż".repeat(1500));
        let tail = read_tail(&mut text.as_bytes());
        assert!(tail.len() <= 2048, "{extra}: {}", tail.len());
        assert!(tail.chars().all(|c| c == 'ż'), "{extra}");
    }
}
