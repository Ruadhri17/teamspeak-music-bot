use std::borrow::Cow;

use crate::template::{Placeholder, Template, UnknownPlaceholder};

fn fill(text: &str) -> String {
    let template: Template = text.parse().unwrap();
    template.render(|placeholder| match placeholder {
        Placeholder::Song => Cow::Borrowed("Daft Punk - Get Lucky"),
        Placeholder::Artist => Cow::Borrowed("Daft Punk"),
        Placeholder::Track => Cow::Borrowed("Get Lucky"),
        Placeholder::Source => Cow::Borrowed("YouTube"),
        Placeholder::Default => Cow::Borrowed("Music Bot"),
        Placeholder::Id => Cow::Borrowed("2"),
    })
}

#[test]
fn placeholders_are_filled_in() {
    assert_eq!(
        fill("Now playing: {song} from {source}"),
        "Now playing: Daft Punk - Get Lucky from YouTube"
    );
    assert_eq!(
        fill("{default} | {song}"),
        "Music Bot | Daft Punk - Get Lucky"
    );
    assert_eq!(fill("{track} by {artist}"), "Get Lucky by Daft Punk");
    assert_eq!(fill("{track}{track}"), "Get LuckyGet Lucky");
    assert_eq!(
        fill("MusicBot{id} - {song}"),
        "MusicBot2 - Daft Punk - Get Lucky"
    );
}

#[test]
fn text_without_placeholders_stays_as_it_is() {
    assert_eq!(fill("Hello!"), "Hello!");
    assert_eq!(fill(""), "");
    let template: Template = "Hello!".parse().unwrap();
    assert_eq!(template.placeholders().count(), 0);
}

#[test]
fn other_braces_are_plain_text() {
    for text in [
        "{ song }",
        "{Song}",
        "{}",
        "{song",
        "song}",
        "[b]{[/b]",
        "{my text}",
    ] {
        let template: Template = text.parse().unwrap();
        let expected = text.replace("{song}", "Daft Punk - Get Lucky");
        assert_eq!(fill(text), expected, "{text}");
        assert_eq!(template.as_str(), text);
    }
}

#[test]
fn double_braces_are_one_brace_of_the_text() {
    for (text, filled) in [
        ("{{song}}", "{song}"),
        ("Bot - {{abc}}", "Bot - {abc}"),
        ("{{{song}}}", "{Daft Punk - Get Lucky}"),
        ("{{", "{"),
        ("}}}", "}}"),
        ("a}}b{{c", "a}b{c"),
        ("{{song}", "{song}"),
        ("{id}}", "2}"),
        ("{{id}}}", "{id}}"),
        ("\u{266a}{id}\u{266a}", "\u{266a}2\u{266a}"),
    ] {
        let template: Template = text.parse().unwrap();
        assert_eq!(fill(text), filled, "{text}");
        assert_eq!(template.as_str(), text);
    }
    let template: Template = "{{id}} {{default}}".parse().unwrap();
    assert_eq!(template.placeholders().count(), 0);
}

#[test]
fn unknown_placeholder_is_an_error() {
    let err = "Now playing: {snog}".parse::<Template>().unwrap_err();
    assert_eq!(err, UnknownPlaceholder("snog".into()));
    assert_eq!(
        err.to_string(),
        "unknown placeholder {snog}, the known ones are {song}, {artist}, {track}, {source}, \
         {default} and {id}, write {{ and }} for a brace of the text"
    );
    assert!("{album} - {song}".parse::<Template>().is_err());
    assert_eq!(
        "{{{snog}}}".parse::<Template>().unwrap_err(),
        UnknownPlaceholder("snog".into())
    );
}

#[test]
fn placeholders_are_listed_in_order() {
    let template: Template = "{default}: {song} ({source}), {song}".parse().unwrap();
    assert_eq!(
        template.placeholders().collect::<Vec<_>>(),
        [
            Placeholder::Default,
            Placeholder::Song,
            Placeholder::Source,
            Placeholder::Song
        ]
    );
}

#[test]
fn template_is_written_back_as_given() {
    for text in ["Now playing: {song}", "Bot{id} {{abc}}"] {
        let template: Template = text.parse().unwrap();
        assert_eq!(String::from(template), text);
    }
}
