use std::num::NonZeroUsize;

use crate::{
    player::queue::{Queue, QueueFull, find, page},
    sources::{Location, TrackRef},
};

fn track(title: &str) -> TrackRef {
    TrackRef {
        location: Location::Local(format!("{title}.mp3").into()),
        title: title.to_string(),
        artist: None,
        duration: None,
        picture: None,
    }
}

fn n(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

fn queue_of(titles: &[&str]) -> Queue {
    let mut queue = Queue::new(None);
    for title in titles {
        queue.push(track(title), 0).unwrap();
    }
    queue
}

fn listed(queue: &Queue) -> Vec<&TrackRef> {
    queue.iter().collect()
}

fn titles(queue: &Queue, number: usize, size: usize) -> Vec<(usize, String)> {
    page(&listed(queue), n(number), n(size))
        .unwrap()
        .entries
        .into_iter()
        .map(|(position, track)| (position, track.title.clone()))
        .collect()
}

#[test]
fn pop_next_keeps_the_order() {
    let mut queue = queue_of(&["a", "b", "c"]);
    assert_eq!(queue.pop_next(), Some(track("a")));
    assert_eq!(queue.pop_next(), Some(track("b")));
    assert_eq!(queue.pop_next(), Some(track("c")));
    assert_eq!(queue.pop_next(), None);
}

#[test]
fn clear_empties_the_queue() {
    let mut queue = queue_of(&["a", "b"]);
    queue.clear();
    assert!(queue.is_empty());
    assert_eq!(queue.pop_next(), None);
}

#[test]
fn max_len_rejects_extra_tracks() {
    let mut queue = Queue::new(Some(n(2)));
    queue.push(track("a"), 0).unwrap();
    queue.push(track("b"), 0).unwrap();
    assert_eq!(queue.push(track("c"), 0), Err(QueueFull(n(2))));
    queue.pop_next();
    assert_eq!(queue.push(track("c"), 1), Err(QueueFull(n(2))));
    assert_eq!(queue.push(track("c"), 0), Ok(()));
}

#[test]
fn queue_full_message() {
    assert_eq!(
        QueueFull(n(500)).to_string(),
        "the queue is full (500 songs)"
    );
}

#[test]
fn empty_queue_has_one_empty_page() {
    let queue = Queue::new(None);
    let first = page(&listed(&queue), n(1), n(15)).unwrap();
    assert_eq!(first.count, 1);
    assert!(first.entries.is_empty());
    assert_eq!(page(&listed(&queue), n(2), n(15)), None);
}

#[test]
fn pages_are_numbered_with_positions() {
    let queue = queue_of(&["a", "b", "c", "d", "e"]);
    assert_eq!(page(&listed(&queue), n(1), n(2)).unwrap().count, 3);
    assert_eq!(titles(&queue, 1, 2), [(1, "a".into()), (2, "b".into())]);
    assert_eq!(titles(&queue, 2, 2), [(3, "c".into()), (4, "d".into())]);
    assert_eq!(titles(&queue, 3, 2), [(5, "e".into())]);
    assert_eq!(page(&listed(&queue), n(4), n(2)), None);
}

#[test]
fn full_last_page_adds_no_empty_page() {
    let queue = queue_of(&["a", "b", "c", "d"]);
    assert_eq!(page(&listed(&queue), n(1), n(2)).unwrap().count, 2);
    assert_eq!(page(&listed(&queue), n(3), n(2)), None);
}

fn by(artist: &str, title: &str) -> TrackRef {
    TrackRef {
        artist: Some(artist.to_string()),
        ..track(title)
    }
}

#[test]
fn find_counts_positions_in_the_whole_queue() {
    let queue = queue_of(&["Other", "Get Lucky", "Third", "Lucky Star"]);
    assert_eq!(find(&listed(&queue), "lucky"), [n(2), n(4)]);
    assert_eq!(find(&listed(&queue), "third"), [n(3)]);
    assert!(find(&listed(&queue), "nothing").is_empty());
}

#[test]
fn find_looks_at_the_artist_too() {
    let mut queue = queue_of(&["Other"]);
    queue.push(by("Daft Punk", "Get Lucky"), 0).unwrap();
    assert_eq!(find(&listed(&queue), "daft punk"), [n(2)]);
    assert_eq!(find(&listed(&queue), "punk - get"), [n(2)]);
}

#[test]
fn find_ignores_case_beyond_ascii() {
    let queue = queue_of(&["Été indien", "Other"]);
    assert_eq!(find(&listed(&queue), "été"), [n(1)]);
    assert_eq!(find(&listed(&queue), "ÉTÉ INDIEN"), [n(1)]);
}

#[test]
fn find_counts_runs_of_spaces_as_one() {
    let queue = queue_of(&["lofi radio  \u{1F305}  lounge", "Other"]);
    assert_eq!(find(&listed(&queue), "radio \u{1F305} lounge"), [n(1)]);
}

#[test]
fn drop_front_stops_at_the_end() {
    let mut queue = queue_of(&["a", "b", "c"]);
    queue.drop_front(0);
    assert_eq!(queue.len(), 3);
    queue.drop_front(2);
    assert_eq!(titles(&queue, 1, 10), [(1, "c".into())]);
    queue.drop_front(5);
    assert!(queue.is_empty());
}

#[test]
fn drain_takes_the_songs_in_order() {
    let mut queue = queue_of(&["a", "b", "c", "d"]);
    assert_eq!(queue.drain(1..3), [track("b"), track("c")]);
    assert_eq!(titles(&queue, 1, 10), [(1, "a".into()), (2, "d".into())]);
    assert!(queue.drain(2..2).is_empty());
}
