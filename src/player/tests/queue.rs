use std::num::NonZeroUsize;

use crate::{
    player::queue::{Queue, QueueFull},
    sources::{Location, TrackRef},
};

fn track(title: &str) -> TrackRef {
    TrackRef {
        location: Location::Local(format!("{title}.mp3").into()),
        title: title.to_string(),
        artist: None,
        duration: None,
    }
}

fn n(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

fn queue_of(titles: &[&str]) -> Queue {
    let mut queue = Queue::new(None);
    for title in titles {
        queue.push(track(title)).unwrap();
    }
    queue
}

fn titles(queue: &Queue, page: usize, size: usize) -> Vec<(usize, String)> {
    queue
        .page(n(page), n(size))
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
fn remove_counts_from_one() {
    let mut queue = queue_of(&["a", "b", "c"]);
    assert_eq!(queue.remove(n(2)), Some(track("b")));
    assert_eq!(queue.pop_next(), Some(track("a")));
    assert_eq!(queue.pop_next(), Some(track("c")));
}

#[test]
fn remove_past_the_end_is_none() {
    let mut queue = queue_of(&["a"]);
    assert_eq!(queue.remove(n(2)), None);
    assert_eq!(queue.pop_next(), Some(track("a")));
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
    queue.push(track("a")).unwrap();
    queue.push(track("b")).unwrap();
    assert_eq!(queue.push(track("c")), Err(QueueFull(n(2))));
    queue.pop_next();
    assert_eq!(queue.push(track("c")), Ok(()));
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
    let page = queue.page(n(1), n(15)).unwrap();
    assert_eq!(page.count, 1);
    assert!(page.entries.is_empty());
    assert_eq!(queue.page(n(2), n(15)), None);
}

#[test]
fn pages_are_numbered_with_positions() {
    let queue = queue_of(&["a", "b", "c", "d", "e"]);
    assert_eq!(queue.page(n(1), n(2)).unwrap().count, 3);
    assert_eq!(titles(&queue, 1, 2), [(1, "a".into()), (2, "b".into())]);
    assert_eq!(titles(&queue, 2, 2), [(3, "c".into()), (4, "d".into())]);
    assert_eq!(titles(&queue, 3, 2), [(5, "e".into())]);
    assert_eq!(queue.page(n(4), n(2)), None);
}

#[test]
fn full_last_page_adds_no_empty_page() {
    let queue = queue_of(&["a", "b", "c", "d"]);
    assert_eq!(queue.page(n(1), n(2)).unwrap().count, 2);
    assert_eq!(queue.page(n(3), n(2)), None);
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
    assert_eq!(queue.find("lucky"), [n(2), n(4)]);
    assert_eq!(queue.find("third"), [n(3)]);
    assert!(queue.find("nothing").is_empty());
}

#[test]
fn find_looks_at_the_artist_too() {
    let mut queue = queue_of(&["Other"]);
    queue.push(by("Daft Punk", "Get Lucky")).unwrap();
    assert_eq!(queue.find("daft punk"), [n(2)]);
    assert_eq!(queue.find("punk - get"), [n(2)]);
}

#[test]
fn find_ignores_case_beyond_ascii() {
    let queue = queue_of(&["Été indien", "Other"]);
    assert_eq!(queue.find("été"), [n(1)]);
    assert_eq!(queue.find("ÉTÉ INDIEN"), [n(1)]);
}

#[test]
fn find_counts_runs_of_spaces_as_one() {
    let queue = queue_of(&["lofi radio  \u{1F305}  lounge", "Other"]);
    assert_eq!(queue.find("radio \u{1F305} lounge"), [n(1)]);
}

#[test]
fn remove_range_takes_both_ends() {
    let mut queue = queue_of(&["a", "b", "c", "d", "e"]);
    let removed = queue.remove_range(n(2)..=n(4)).unwrap();
    let removed: Vec<&str> = removed.iter().map(|track| track.title.as_str()).collect();
    assert_eq!(removed, ["b", "c", "d"]);
    assert_eq!(titles(&queue, 1, 10), [(1, "a".into()), (2, "e".into())]);
}

#[test]
fn remove_range_of_one_and_to_the_end() {
    let mut queue = queue_of(&["a", "b", "c"]);
    assert_eq!(queue.remove_range(n(2)..=n(2)).unwrap().len(), 1);
    assert_eq!(queue.remove_range(n(1)..=n(2)).unwrap().len(), 2);
    assert!(queue.is_empty());
}

#[test]
fn remove_range_past_the_end_removes_nothing() {
    let mut queue = queue_of(&["a", "b", "c"]);
    assert!(queue.remove_range(n(2)..=n(4)).is_none());
    assert!(queue.remove_range(n(4)..=n(4)).is_none());
    assert_eq!(queue.len(), 3);
}

#[test]
#[allow(clippy::reversed_empty_ranges)]
fn remove_range_going_down_removes_nothing() {
    let mut queue = queue_of(&["a", "b", "c"]);
    assert!(queue.remove_range(n(3)..=n(2)).is_none());
    assert_eq!(queue.len(), 3);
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
