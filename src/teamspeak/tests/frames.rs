use tokio::sync::{mpsc, watch};

use crate::{
    audio::{FRAME_SAMPLES, Frame},
    teamspeak::{
        Heard,
        frames::{Frames, Pcm, Streams},
    },
};

fn audio(stream: u64, n: u16) -> Frame {
    Frame::Audio {
        stream,
        pcm: Box::new([f32::from(n); FRAME_SAMPLES]),
    }
}

fn end(stream: u64) -> Frame {
    Frame::End { stream }
}

fn frames(start: usize, queued: Vec<Frame>) -> (Frames, mpsc::Sender<Frame>) {
    let (frames, tx, _) = counting(start, queued);
    (frames, tx)
}

fn counting(
    start: usize,
    queued: Vec<Frame>,
) -> (Frames, mpsc::Sender<Frame>, watch::Receiver<Heard>) {
    let (tx, rx) = mpsc::channel(64);
    for frame in queued {
        tx.try_send(frame).unwrap();
    }
    let (heard_tx, heard_rx) = watch::channel(Heard::default());
    (Frames::new(rx, start, heard_tx), tx, heard_rx)
}

fn heard(stream: u64, frames: u64) -> Heard {
    Heard { stream, frames }
}

fn n(pcm: Option<Pcm>) -> Option<u16> {
    pcm.map(|pcm| pcm[0] as u16)
}

#[test]
fn silence_waits_for_the_start_buffer() {
    let (mut frames, tx) = frames(3, vec![audio(1, 1), audio(1, 2)]);
    assert_eq!(n(frames.next(0.into(), false)), None);
    tx.try_send(audio(1, 3)).unwrap();
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    assert_eq!(n(frames.next(0.into(), true)), Some(2));
    assert_eq!(n(frames.next(0.into(), true)), Some(3));
}

#[test]
fn while_speaking_the_next_frame_goes_out_at_once() {
    let (mut frames, _tx) = frames(5, vec![audio(1, 1)]);
    assert_eq!(n(frames.next(0.into(), true)), Some(1));
}

#[test]
fn a_stream_shorter_than_the_start_buffer_starts_once_its_end_is_in() {
    let (mut frames, _tx) = frames(10, vec![audio(1, 1), end(1)]);
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    assert!(frames.take_ended().is_empty());
    assert_eq!(n(frames.next(0.into(), true)), None);
    assert_eq!(frames.take_ended(), [1]);
}

#[test]
fn the_next_stream_follows_its_end_in_the_same_tick() {
    let (mut frames, _tx) = frames(1, vec![audio(1, 1), end(1), audio(2, 7)]);
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    assert_eq!(n(frames.next(0.into(), true)), Some(7));
    assert_eq!(frames.take_ended(), [1]);
    assert!(frames.take_ended().is_empty());
}

#[test]
fn stopped_streams_are_dropped_with_their_end() {
    let (mut frames, _tx) = frames(1, vec![audio(1, 1), end(1), audio(2, 5)]);
    assert_eq!(n(frames.next(2.into(), false)), Some(5));
    assert!(frames.take_ended().is_empty());
}

#[test]
fn a_stop_drops_frames_gathered_for_the_start() {
    let (mut frames, tx) = frames(3, vec![audio(1, 1), audio(1, 2)]);
    assert_eq!(n(frames.next(0.into(), false)), None);
    tx.try_send(audio(2, 9)).unwrap();
    tx.try_send(end(2)).unwrap();
    assert_eq!(n(frames.next(2.into(), false)), Some(9));
}

#[test]
fn after_running_dry_the_start_buffer_fills_again() {
    let (mut frames, tx) = frames(2, vec![audio(1, 1), audio(1, 2)]);
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    assert_eq!(n(frames.next(0.into(), true)), Some(2));
    assert_eq!(n(frames.next(0.into(), true)), None);
    tx.try_send(audio(1, 3)).unwrap();
    assert_eq!(n(frames.next(0.into(), false)), None);
    tx.try_send(audio(1, 4)).unwrap();
    assert_eq!(n(frames.next(0.into(), false)), Some(3));
}

#[test]
fn a_pause_keeps_one_frame_and_frees_the_channel_of_stopped_streams() {
    let (mut frames, tx) = frames(1, vec![audio(1, 1), audio(1, 2), audio(2, 3), audio(2, 4)]);
    frames.hold(2.into());
    assert_eq!(tx.capacity(), 63);
    frames.hold(2.into());
    assert_eq!(tx.capacity(), 63);
    assert_eq!(n(frames.next(2.into(), false)), Some(3));
    assert_eq!(n(frames.next(2.into(), true)), Some(4));
}

#[test]
fn an_empty_channel_gives_nothing() {
    let (mut frames, _tx) = frames(1, Vec::new());
    assert_eq!(n(frames.next(0.into(), false)), None);
    assert_eq!(n(frames.next(0.into(), true)), None);
    frames.hold(0.into());
    assert!(frames.take_ended().is_empty());
}

#[test]
fn a_stream_without_its_end_is_still_playing() {
    let (mut frames, tx) = frames(1, vec![audio(1, 1)]);
    assert!(!frames.mid_stream(0.into()));
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    assert_eq!(n(frames.next(0.into(), true)), None);
    assert!(frames.mid_stream(0.into()));
    assert!(!frames.mid_stream(2.into()));
    tx.try_send(end(1)).unwrap();
    assert_eq!(n(frames.next(0.into(), true)), None);
    assert!(!frames.mid_stream(0.into()));
}

#[test]
fn heard_counts_the_frames_sent_of_the_last_stream() {
    let (mut frames, _tx, heard_rx) =
        counting(1, vec![audio(1, 1), audio(1, 2), end(1), audio(2, 3)]);
    assert_eq!(*heard_rx.borrow(), Heard::default());
    frames.next(0.into(), false);
    frames.next(0.into(), true);
    assert_eq!(*heard_rx.borrow(), heard(1, 2));
    frames.next(0.into(), true);
    assert_eq!(*heard_rx.borrow(), heard(2, 1));
}

#[test]
fn heard_stays_during_a_pause_and_skips_stopped_streams() {
    let (mut frames, _tx, heard_rx) = counting(1, vec![audio(1, 1), audio(1, 2), audio(2, 3)]);
    frames.next(0.into(), false);
    frames.hold(2.into());
    assert_eq!(*heard_rx.borrow(), heard(1, 1));
    frames.next(2.into(), false);
    assert_eq!(*heard_rx.borrow(), heard(2, 1));
}

#[test]
fn frames_gathered_for_the_start_are_not_heard_yet() {
    let (mut frames, tx, heard_rx) = counting(3, vec![audio(1, 1), audio(1, 2)]);
    assert_eq!(n(frames.next(0.into(), false)), None);
    assert_eq!(*heard_rx.borrow(), Heard::default());
    tx.try_send(audio(1, 3)).unwrap();
    frames.next(0.into(), false);
    assert_eq!(*heard_rx.borrow(), heard(1, 1));
}

fn skipping(skipped: &[u64]) -> Streams<'_> {
    Streams { min: 0, skipped }
}

#[test]
fn a_skipped_stream_is_dropped_between_the_ones_that_play() {
    let (mut frames, _tx) = frames(
        1,
        vec![audio(1, 1), end(1), audio(2, 2), end(2), audio(3, 3)],
    );
    assert_eq!(n(frames.next(skipping(&[2]), false)), Some(1));
    assert_eq!(n(frames.next(skipping(&[2]), true)), Some(3));
    assert_eq!(frames.take_ended(), [1]);
}

#[test]
fn a_pause_drops_a_skipped_stream_behind_the_one_heard() {
    let (mut frames, tx) = frames(1, vec![audio(1, 1), audio(2, 2), end(2), audio(3, 3)]);
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    frames.hold(skipping(&[2]));
    assert_eq!(tx.capacity(), 64);
    assert_eq!(n(frames.next(skipping(&[2]), false)), Some(3));
}

#[test]
fn a_skip_drops_frames_gathered_for_the_start() {
    let (mut frames, tx) = frames(4, vec![audio(1, 1), audio(2, 2), audio(2, 3)]);
    assert_eq!(n(frames.next(0.into(), false)), None);
    tx.try_send(audio(3, 4)).unwrap();
    assert_eq!(n(frames.next(skipping(&[2]), false)), None);
    tx.try_send(end(3)).unwrap();
    assert_eq!(n(frames.next(skipping(&[2]), false)), Some(1));
    assert_eq!(n(frames.next(skipping(&[2]), true)), Some(4));
}

#[test]
fn a_skipped_stream_is_not_mid_stream() {
    let (mut frames, _tx) = frames(1, vec![audio(2, 1)]);
    assert_eq!(n(frames.next(0.into(), false)), Some(1));
    assert!(frames.mid_stream(0.into()));
    assert!(!frames.mid_stream(skipping(&[2])));
}

#[test]
fn a_skipped_stream_does_not_fill_the_start_buffer() {
    let (mut frames, _tx) = frames(3, vec![audio(2, 1), audio(2, 2), audio(3, 3)]);
    assert_eq!(n(frames.next(skipping(&[2]), false)), None);
}

#[test]
fn the_end_of_a_skipped_stream_does_not_start_the_next() {
    let (mut frames, tx) = frames(3, vec![audio(2, 1), end(2), audio(3, 5)]);
    assert_eq!(n(frames.next(skipping(&[2]), false)), None);
    tx.try_send(audio(3, 6)).unwrap();
    tx.try_send(audio(3, 7)).unwrap();
    assert_eq!(n(frames.next(skipping(&[2]), false)), Some(5));
    assert!(frames.take_ended().is_empty());
}
