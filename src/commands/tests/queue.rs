use std::num::NonZeroUsize;

use super::parse::{err, ok};
use crate::commands::{Command, CommandError, QueuePosition};

fn n(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

fn remove(position: QueuePosition) -> Command {
    Command::QueueRemove { position }
}

#[test]
fn bare_queue_shows_the_first_page() {
    assert_eq!(ok("!queue"), Command::QueueShow { page: n(1) });
}

#[test]
fn a_number_is_a_page() {
    assert_eq!(ok("!queue 3"), Command::QueueShow { page: n(3) });
}

#[test]
fn bad_pages_are_refused() {
    assert_eq!(err("!queue 0"), CommandError::InvalidNumber("0".into()));
    assert_eq!(err("!queue -1"), CommandError::InvalidNumber("-1".into()));
    assert_eq!(err("!queue 1 2"), CommandError::Usage("!queue [page]"));
}

#[test]
fn remove_by_number() {
    assert_eq!(ok("!queue remove 5"), remove(QueuePosition::Number(n(5))));
}

#[test]
fn remove_last_in_any_case() {
    for text in [
        "!queue remove last",
        "!queue remove Last",
        "!queue remove LAST",
    ] {
        assert_eq!(ok(text), remove(QueuePosition::Last), "{text}");
    }
}

#[test]
fn a_position_as_copied_from_the_queue() {
    for word in ["3", "#3", "3.", "+3"] {
        assert_eq!(
            ok(&format!("!queue remove {word}")),
            remove(QueuePosition::Number(n(3))),
            "{word}"
        );
        assert_eq!(
            ok(&format!("!queue {word}")),
            Command::QueueShow { page: n(3) },
            "{word}"
        );
    }
}

#[test]
fn several_numbers_are_no_name() {
    for text in [
        "!queue remove 1 2",
        "!queue remove #1 3.",
        "!queue remove 1..2 4",
        "!queue remove 1..2 3..4",
    ] {
        assert_eq!(
            err(text),
            CommandError::Usage("!queue remove <number>|<from>..<to>|last|<name>"),
            "{text}"
        );
    }
}

#[test]
fn a_sign_alone_is_a_name() {
    for word in ["-", "#", "+", "."] {
        assert_eq!(
            ok(&format!("!queue remove {word}")),
            remove(QueuePosition::Name(word.into())),
            "{word}"
        );
    }
}

#[test]
fn remove_by_name_keeps_the_words() {
    assert_eq!(
        ok("!queue remove  get   lucky"),
        remove(QueuePosition::Name("get lucky".into()))
    );
    assert_eq!(
        ok("!queue remove 3 doors down"),
        remove(QueuePosition::Name("3 doors down".into()))
    );
    assert_eq!(
        ok("!queue remove last christmas"),
        remove(QueuePosition::Name("last christmas".into()))
    );
}

#[test]
fn a_number_that_is_no_position_is_refused() {
    assert_eq!(
        err("!queue remove 0"),
        CommandError::InvalidNumber("0".into())
    );
    assert_eq!(
        err("!queue remove -2"),
        CommandError::InvalidNumber("-2".into())
    );
    assert_eq!(
        err("!queue remove #0"),
        CommandError::InvalidNumber("#0".into())
    );
}

#[test]
fn remove_needs_something_to_remove() {
    assert_eq!(
        err("!queue remove"),
        CommandError::Usage("!queue remove <number>|<from>..<to>|last|<name>")
    );
}

#[test]
fn clear() {
    assert_eq!(ok("!queue clear"), Command::QueueClear);
}

#[test]
fn unknown_queue_command() {
    for text in ["!queue shuffle", "!queue show", "!queue clear all"] {
        assert_eq!(
            err(text),
            CommandError::UnknownCommand("!queue [page]|remove|jump|clear|help"),
            "{text}"
        );
    }
}

#[test]
fn remove_a_range() {
    assert_eq!(
        ok("!queue remove 2..4"),
        remove(QueuePosition::Range(n(2)..=n(4)))
    );
    assert_eq!(
        ok("!queue remove #2..#4."),
        remove(QueuePosition::Range(n(2)..=n(4)))
    );
    assert_eq!(
        ok("!queue remove 3..3"),
        remove(QueuePosition::Range(n(3)..=n(3)))
    );
}

#[test]
fn a_range_going_down_is_refused() {
    let error = err("!queue remove 4..2");
    assert_eq!(
        error,
        CommandError::ReversedRange {
            from: n(4),
            to: n(2)
        }
    );
    assert_eq!(
        error.to_string(),
        "a range starts at the smaller number, try 2..4"
    );
}

#[test]
fn a_range_with_no_position_is_refused() {
    assert_eq!(
        err("!queue remove 0..3"),
        CommandError::InvalidNumber("0".into())
    );
    assert_eq!(
        err("!queue remove 1..-3"),
        CommandError::InvalidNumber("-3".into())
    );
}

#[test]
fn half_a_range_is_a_name() {
    for word in ["3..", "..3", "1...3", "a..b"] {
        assert_eq!(
            ok(&format!("!queue remove {word}")),
            remove(QueuePosition::Name(word.into())),
            "{word}"
        );
    }
}

#[test]
fn jump_to_a_position() {
    for word in ["3", "#3", "3.", "+3"] {
        assert_eq!(
            ok(&format!("!queue jump {word}")),
            Command::QueueJump { position: n(3) },
            "{word}"
        );
    }
}

#[test]
fn jump_needs_one_position() {
    for text in [
        "!queue jump",
        "!queue jump lucky",
        "!queue jump last",
        "!queue jump 1 2",
        "!queue jump 1..2",
    ] {
        assert_eq!(
            err(text),
            CommandError::Usage("!queue jump <number>"),
            "{text}"
        );
    }
    assert_eq!(
        err("!queue jump 0"),
        CommandError::InvalidNumber("0".into())
    );
}
