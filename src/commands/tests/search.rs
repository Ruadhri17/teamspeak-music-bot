use std::num::NonZeroUsize;

use super::parse::{err, ok};
use crate::{
    commands::{Command, CommandError, PICK_USAGE, SEARCH_USAGE},
    config::SourceKind,
    sources::SearchKind,
};

fn search(phrase: &str, source: Option<SourceKind>) -> Command {
    search_for(phrase, source, SearchKind::Track)
}

fn search_for(phrase: &str, source: Option<SourceKind>, kind: SearchKind) -> Command {
    Command::Search {
        phrase: phrase.to_owned(),
        source,
        kind,
    }
}

fn pick(number: usize) -> Command {
    Command::Pick {
        number: NonZeroUsize::new(number).unwrap(),
    }
}

#[test]
fn a_phrase_is_searched_in_the_default_source() {
    assert_eq!(ok("!search get lucky"), search("get lucky", None));
}

#[test]
fn the_source_comes_before_the_phrase() {
    assert_eq!(
        ok("!search --source radio Radio 357"),
        search("Radio 357", Some(SourceKind::Radio))
    );
    assert_eq!(
        ok("!search --source SoundCloud get lucky"),
        search("get lucky", Some(SourceKind::Soundcloud))
    );
    assert_eq!(
        ok("!search --track --source youtube get lucky"),
        search("get lucky", Some(SourceKind::Youtube))
    );
    assert_eq!(
        ok("!search get lucky --source radio"),
        search("get lucky --source radio", None)
    );
}

#[test]
fn a_wrong_source_or_flag_is_told() {
    assert_eq!(
        err("!search --source vinyl x"),
        CommandError::UnknownSource("vinyl".to_owned())
    );
    assert_eq!(
        err("!search --source"),
        CommandError::MissingValue("--source")
    );
    assert_eq!(
        err("!search --source radio --source youtube x"),
        CommandError::RepeatedFlag("--source")
    );
    assert_eq!(
        err("!search --fast x"),
        CommandError::UnknownFlag("--fast".to_owned())
    );
    assert_eq!(
        err("!search --album --playlist x"),
        CommandError::ConflictingKinds
    );
    assert_eq!(err("!search --help"), CommandError::Usage(SEARCH_USAGE));
}

#[test]
fn albums_and_playlists_are_searched_like_with_play() {
    assert_eq!(
        ok("!search --album random access memories"),
        search_for("random access memories", None, SearchKind::Album)
    );
    assert_eq!(
        ok("!search --source youtube --playlist chill evening"),
        search_for(
            "chill evening",
            Some(SourceKind::Youtube),
            SearchKind::Playlist
        )
    );
    assert_eq!(
        ok("!search --playlist --source soundcloud chill"),
        search_for("chill", Some(SourceKind::Soundcloud), SearchKind::Playlist)
    );
}

#[test]
fn a_search_needs_a_phrase() {
    assert_eq!(err("!search"), CommandError::Usage(SEARCH_USAGE));
    assert_eq!(
        err("!search --source radio"),
        CommandError::Usage(SEARCH_USAGE)
    );
}

#[test]
fn a_link_is_not_searched() {
    assert_eq!(
        err("!search https://www.youtube.com/watch?v=5NV6Rdv1a3I"),
        CommandError::SearchLink
    );
    assert_eq!(
        err("!search [URL]https://www.youtube.com/watch?v=5NV6Rdv1a3I[/URL]"),
        CommandError::SearchLink
    );
}

#[test]
fn a_pick_is_one_number_as_the_list_shows_it() {
    assert_eq!(ok("!pick 2"), pick(2));
    assert_eq!(ok("!pick #3"), pick(3));
    assert_eq!(ok("!pick 4."), pick(4));
}

#[test]
fn a_pick_of_anything_else_is_told() {
    assert_eq!(err("!pick"), CommandError::Usage(PICK_USAGE));
    assert_eq!(err("!pick two"), CommandError::Usage(PICK_USAGE));
    assert_eq!(err("!pick 1 2"), CommandError::Usage(PICK_USAGE));
    assert_eq!(err("!pick 1..2"), CommandError::Usage(PICK_USAGE));
    assert_eq!(err("!pick 0"), CommandError::InvalidNumber("0".to_owned()));
}
