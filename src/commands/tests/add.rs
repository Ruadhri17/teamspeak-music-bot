use url::Url;

use super::parse::{err, ok};
use crate::{
    commands::{Command, CommandError},
    config::SourceKind,
    sources::{QueryType, SearchKind},
};

fn add(query: &str, source: Option<SourceKind>, kind: SearchKind) -> Command {
    Command::Add {
        query: QueryType::Phrase(query.to_owned()),
        source,
        kind,
    }
}

fn add_link(link: &str) -> Command {
    Command::Add {
        query: QueryType::Link(Url::parse(link).unwrap()),
        source: None,
        kind: SearchKind::Track,
    }
}

#[test]
fn phrase_without_flags() {
    assert_eq!(
        ok("!play daft punk one more time"),
        add("daft punk one more time", None, SearchKind::Track)
    );
}

#[test]
fn link_becomes_a_link() {
    assert_eq!(
        ok("!play https://soundcloud.com/artist/track"),
        add_link("https://soundcloud.com/artist/track")
    );
}

#[test]
fn schemeless_youtube_link_becomes_a_link() {
    assert_eq!(
        ok("!play youtu.be/5NV6Rdv1a3I"),
        add_link("https://youtu.be/5NV6Rdv1a3I")
    );
}

#[test]
fn ts3_url_tag_is_removed() {
    assert_eq!(
        ok("!play [URL]https://www.youtube.com/watch?v=5NV6Rdv1a3I[/URL]"),
        add_link("https://www.youtube.com/watch?v=5NV6Rdv1a3I")
    );
}

#[test]
fn url_tag_is_case_insensitive() {
    assert_eq!(
        ok("!play [url]https://youtu.be/5NV6Rdv1a3I[/Url]"),
        add_link("https://youtu.be/5NV6Rdv1a3I")
    );
}

#[test]
fn url_tag_with_value_gives_the_link_not_the_text() {
    assert_eq!(
        ok("!play [URL=https://youtu.be/5NV6Rdv1a3I]my favourite song[/URL]"),
        add_link("https://youtu.be/5NV6Rdv1a3I")
    );
}

#[test]
fn a_link_takes_no_flags() {
    for text in [
        "!play --source youtube https://youtu.be/5NV6Rdv1a3I",
        "!play --source youtube [URL]https://youtu.be/5NV6Rdv1a3I[/URL]",
        "!play --track https://youtu.be/5NV6Rdv1a3I",
        "!play --album https://www.youtube.com/playlist?list=PL1234567890",
        "!play --playlist youtu.be/5NV6Rdv1a3I",
        "!play --source local --track https://example.com/song",
        "!play --track [URL=https://youtu.be/5NV6Rdv1a3I]a song[/URL]",
        "!play https://youtu.be/5NV6Rdv1a3I --album",
        "!play [URL]https://youtu.be/5NV6Rdv1a3I[/URL] --playlist",
        "!play [URL=https://youtu.be/5NV6Rdv1a3I]a song[/URL] --source youtube",
    ] {
        assert_eq!(err(text), CommandError::FlagsWithLink, "{text}");
    }
}

#[test]
fn a_path_after_the_local_source_is_not_a_link() {
    assert_eq!(
        ok("!play --source local albums/discovery/one.mp3"),
        add(
            "albums/discovery/one.mp3",
            Some(SourceKind::Local),
            SearchKind::Track
        )
    );
}

#[test]
fn flags_still_work_with_a_phrase() {
    assert_eq!(
        ok("!play --source youtube --album random access memories"),
        add(
            "random access memories",
            Some(SourceKind::Youtube),
            SearchKind::Album
        )
    );
}

#[test]
fn id_keeps_its_case_inside_url_tag() {
    assert_eq!(
        ok("!play [URL]https://youtu.be/AbCdEfGhIjK[/URL]"),
        add_link("https://youtu.be/AbCdEfGhIjK")
    );
}

#[test]
fn half_a_tag_is_left_alone() {
    assert_eq!(
        ok("!play [URL]lofi"),
        add("[URL]lofi", None, SearchKind::Track)
    );
    assert_eq!(
        ok("!play lofi[/URL]"),
        add("lofi[/URL]", None, SearchKind::Track)
    );
    assert_eq!(
        ok("!play [URL=lofi[/URL]"),
        add("[URL=lofi[/URL]", None, SearchKind::Track)
    );
}

#[test]
fn tag_in_the_middle_of_a_phrase_is_left_alone() {
    assert_eq!(
        ok("!play songs like [URL]x[/URL] please"),
        add("songs like [URL]x[/URL] please", None, SearchKind::Track)
    );
}

#[test]
fn multi_byte_text_near_the_tag_does_not_panic() {
    assert_eq!(ok("!play żółć"), add("żółć", None, SearchKind::Track));
    assert_eq!(ok("!play ąę[/URL"), add("ąę[/URL", None, SearchKind::Track));
}

#[test]
fn path_with_spaces_is_kept_whole() {
    assert_eq!(
        ok("!play /mnt/c/Users/Some User/a b.mp3"),
        add("/mnt/c/Users/Some User/a b.mp3", None, SearchKind::Track)
    );
}

#[test]
fn source_flag() {
    assert_eq!(
        ok("!play --source youtube lofi"),
        add("lofi", Some(SourceKind::Youtube), SearchKind::Track)
    );
}

#[test]
fn every_source_name() {
    let names = [
        ("youtube", SourceKind::Youtube),
        ("soundcloud", SourceKind::Soundcloud),
        ("local", SourceKind::Local),
        ("radio", SourceKind::Radio),
        ("twitch", SourceKind::Twitch),
    ];
    for (name, kind) in names {
        let command = ok(&format!("!play --source {name} x"));
        assert_eq!(command, add("x", Some(kind), SearchKind::Track));
    }
}

#[test]
fn source_name_is_case_insensitive() {
    assert_eq!(
        ok("!play --source SoundCloud x"),
        add("x", Some(SourceKind::Soundcloud), SearchKind::Track)
    );
}

#[test]
fn every_kind_flag() {
    assert_eq!(ok("!play --track x"), add("x", None, SearchKind::Track));
    assert_eq!(ok("!play --album x"), add("x", None, SearchKind::Album));
    assert_eq!(
        ok("!play --playlist x"),
        add("x", None, SearchKind::Playlist)
    );
}

#[test]
fn flags_in_any_order() {
    let expected = add("discovery", Some(SourceKind::Youtube), SearchKind::Album);
    assert_eq!(ok("!play --album --source youtube discovery"), expected);
    assert_eq!(ok("!play --source youtube --album discovery"), expected);
}

#[test]
fn flags_after_the_phrase_are_part_of_it() {
    assert_eq!(
        ok("!play daft punk --album"),
        add("daft punk --album", None, SearchKind::Track)
    );
}

#[test]
fn missing_query() {
    let usage = CommandError::Usage(
        "!play <link> | [--track|--album|--playlist] [--source <name>] <phrase>",
    );
    assert_eq!(err("!play"), usage);
    assert_eq!(err("!play --album"), usage);
    assert_eq!(err("!play --source youtube"), usage);
}

#[test]
fn empty_url_tag_is_missing_query() {
    let usage = CommandError::Usage(
        "!play <link> | [--track|--album|--playlist] [--source <name>] <phrase>",
    );
    assert_eq!(err("!play [URL][/URL]"), usage);
    assert_eq!(err("!play [URL=]text[/URL]"), usage);
}

#[test]
fn source_without_value() {
    assert_eq!(
        err("!play --source"),
        CommandError::MissingValue("--source")
    );
}

#[test]
fn source_followed_by_flag_is_unknown_source() {
    assert_eq!(
        err("!play --source --album x"),
        CommandError::UnknownSource("--album".into())
    );
}

#[test]
fn unknown_source() {
    assert_eq!(
        err("!play --source deezer x"),
        CommandError::UnknownSource("deezer".into())
    );
}

#[test]
fn unknown_flag() {
    assert_eq!(
        err("!play --sorce youtube x"),
        CommandError::UnknownFlag("--sorce".into())
    );
}

#[test]
fn repeated_source() {
    assert_eq!(
        err("!play --source local --source youtube x"),
        CommandError::RepeatedFlag("--source")
    );
}

#[test]
fn conflicting_kinds() {
    assert_eq!(
        err("!play --album --playlist x"),
        CommandError::ConflictingKinds
    );
    assert_eq!(
        err("!play --track --track x"),
        CommandError::ConflictingKinds
    );
}

#[test]
fn typed_words_in_errors_cannot_format_the_chat() {
    assert_eq!(
        err("!play --x[b] y").to_string(),
        "unknown flag --x\\[b\\], try: --source, --track, --album, --playlist"
    );
    assert_eq!(
        err("!play --source [url]x y").to_string(),
        "unknown source \\[url\\]x, try: youtube, soundcloud, local, radio"
    );
}
