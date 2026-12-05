use url::Url;

use crate::{
    config::SourceKind,
    sources::{QueryType, link_source, parse_query},
};

fn link(text: &str) -> QueryType {
    QueryType::Link(Url::parse(text).unwrap())
}

fn phrase(text: &str) -> QueryType {
    QueryType::Phrase(text.to_owned())
}

#[test]
fn text_with_spaces_is_a_phrase() {
    assert_eq!(parse_query("get lucky"), phrase("get lucky"));
    assert_eq!(parse_query("daft\tpunk"), phrase("daft\tpunk"));
}

#[test]
fn text_with_spaces_is_a_phrase_even_if_it_starts_with_a_link() {
    let text = "https://youtu.be/5NV6Rdv1a3I please";
    assert_eq!(parse_query(text), phrase(text));
}

#[test]
fn single_word_is_a_phrase() {
    assert_eq!(parse_query("Darude"), phrase("Darude"));
}

#[test]
fn http_and_https_links_are_links() {
    for text in [
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I",
        "http://youtu.be/5NV6Rdv1a3I",
        "HTTPS://YOUTU.BE/5NV6Rdv1a3I",
    ] {
        assert_eq!(parse_query(text), link(text), "{text}");
    }
}

#[test]
fn link_with_unknown_host_stays_a_link() {
    assert_eq!(
        parse_query("https://evil.com/x"),
        link("https://evil.com/x")
    );
}

#[test]
fn other_schemes_are_phrases() {
    for text in [
        "abba:waterloo",
        "localhost:8080",
        "ftp://youtube.com/watch?v=5NV6Rdv1a3I",
        "file:///etc/passwd",
        "javascript:alert(1)",
    ] {
        assert_eq!(parse_query(text), phrase(text), "{text}");
    }
}

#[test]
fn schemeless_link_to_known_host_gets_https() {
    let cases = [
        ("youtu.be/5NV6Rdv1a3I", "https://youtu.be/5NV6Rdv1a3I"),
        ("YOUTU.BE/5NV6Rdv1a3I", "https://youtu.be/5NV6Rdv1a3I"),
        (
            "www.youtube.com/watch?v=5NV6Rdv1a3I",
            "https://www.youtube.com/watch?v=5NV6Rdv1a3I",
        ),
        (
            "music.youtube.com/watch?v=5NV6Rdv1a3I",
            "https://music.youtube.com/watch?v=5NV6Rdv1a3I",
        ),
        (
            "soundcloud.com/user/track",
            "https://soundcloud.com/user/track",
        ),
        (
            "on.soundcloud.com/AbC123",
            "https://on.soundcloud.com/AbC123",
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(parse_query(text), link(expected), "{text}");
    }
}

#[test]
fn schemeless_text_with_unknown_host_is_a_phrase() {
    for text in [
        "Mr.Brightside",
        "evil.com/watch?v=5NV6Rdv1a3I",
        "youtube.com.evil.net/watch?v=5NV6Rdv1a3I",
        "127.0.0.1/song.mp3",
    ] {
        assert_eq!(parse_query(text), phrase(text), "{text}");
    }
}

#[test]
fn id_keeps_its_case_in_a_schemeless_link() {
    let QueryType::Link(url) = parse_query("YOUTU.BE/AbCdEfGhIjK") else {
        panic!("expected a link");
    };
    assert_eq!(url.path(), "/AbCdEfGhIjK");
}

#[test]
fn empty_text_is_an_empty_phrase() {
    assert_eq!(parse_query(""), phrase(""));
}

fn source_of(text: &str) -> SourceKind {
    link_source(&Url::parse(text).unwrap())
}

#[test]
fn youtube_hosts_belong_to_youtube() {
    for url in [
        "https://www.youtube.com/watch?v=5NV6Rdv1a3I",
        "https://youtu.be/5NV6Rdv1a3I",
        "https://music.youtube.com/playlist?list=PLx",
        "https://m.youtube.com/watch?v=5NV6Rdv1a3I",
    ] {
        assert_eq!(source_of(url), SourceKind::Youtube, "{url}");
    }
}

#[test]
fn soundcloud_hosts_belong_to_soundcloud() {
    for url in [
        "https://soundcloud.com/user/track",
        "https://www.soundcloud.com/user/sets/set",
        "https://m.soundcloud.com/user/track",
        "https://on.soundcloud.com/AbC123",
    ] {
        assert_eq!(source_of(url), SourceKind::Soundcloud, "{url}");
    }
}

#[test]
fn other_and_lookalike_hosts_belong_to_the_radio() {
    for url in [
        "https://example.com/watch?v=5NV6Rdv1a3I",
        "https://youtube.com.evil.example/watch?v=5NV6Rdv1a3I",
        "https://notyoutube.com/watch?v=5NV6Rdv1a3I",
        "https://soundcloud.com.evil.example/user/track",
        "https://api.soundcloud.com/tracks/1",
    ] {
        assert_eq!(source_of(url), SourceKind::Radio, "{url}");
    }
}

#[test]
fn twitch_hosts_belong_to_twitch() {
    for url in [
        "https://www.twitch.tv/somechannel",
        "https://twitch.tv/videos/123",
        "https://m.twitch.tv/somechannel",
    ] {
        assert_eq!(source_of(url), SourceKind::Twitch, "{url}");
    }
    assert_eq!(
        source_of("https://clips.twitch.tv/Slug"),
        SourceKind::Twitch
    );
    assert_eq!(
        source_of("https://player.twitch.tv/?channel=x"),
        SourceKind::Twitch
    );
    assert_eq!(
        source_of("https://twitch.tv.evil.example/x"),
        SourceKind::Radio
    );
}

#[test]
fn a_twitch_link_without_a_scheme_is_a_link() {
    assert!(matches!(
        parse_query("twitch.tv/somechannel"),
        QueryType::Link(_)
    ));
}

#[test]
fn a_twitch_clip_without_a_scheme_is_a_link() {
    assert!(matches!(
        parse_query("clips.twitch.tv/SomeSlug"),
        QueryType::Link(_)
    ));
}
