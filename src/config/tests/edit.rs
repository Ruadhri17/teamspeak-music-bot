use toml_edit::Value;

use crate::config::edit::{EditError, set, values};

fn set_text(document: &str, key: &str, value: &str) -> String {
    set(document, key, value.parse::<Value>().unwrap()).unwrap()
}

#[test]
fn a_value_keeps_the_comments_around_it() {
    let document = "# Head.\n[queue]\n# Above.\nshow_page_size = 15   # [live] rows\nother = 1\n";
    assert_eq!(
        set_text(document, "queue.show_page_size", "5"),
        "# Head.\n[queue]\n# Above.\nshow_page_size = 5   # [live] rows\nother = 1\n"
    );
}

#[test]
fn a_commented_key_is_added_to_its_section() {
    let document =
        "[teamspeak]\nnickname = \"Bot\"\n# home_channel = 22  # [live]\n\n[audio]\nbitrate = 96\n";
    assert_eq!(
        set_text(document, "teamspeak.home_channel", "7"),
        "[teamspeak]\nnickname = \"Bot\"\nhome_channel = 7\n# home_channel = 22  # [live]\n\n[audio]\nbitrate = 96\n"
    );
}

#[test]
fn a_missing_section_is_added() {
    assert_eq!(
        set_text(
            "[queue]\nshow_page_size = 15\n",
            "events.on_connect.message",
            "\"hi\""
        ),
        "[queue]\nshow_page_size = 15\n\n[events.on_connect]\nmessage = \"hi\"\n"
    );
}

#[test]
fn a_key_of_an_inline_table_is_set_in_it() {
    assert_eq!(
        set_text(
            "[events.on_idle]\nmove_to = { channel = 22 }\n",
            "events.on_idle.move_to.channel",
            "\"Lobby\""
        ),
        "[events.on_idle]\nmove_to = { channel = \"Lobby\" }\n"
    );
}

#[test]
fn a_value_in_place_of_a_section_is_an_error() {
    let err = set(
        "[logging]\nlevel = \"info\"\n",
        "logging.level.x",
        Value::from(1),
    )
    .unwrap_err();
    assert!(
        matches!(&err, EditError::NotASection(part) if part == "level"),
        "{err:?}"
    );
}

#[test]
fn a_broken_document_is_an_error() {
    assert!(matches!(
        set("[queue\n", "queue.show_page_size", Value::from(1)),
        Err(EditError::Parse(_))
    ));
}

#[test]
fn a_value_is_tried_as_toml_then_as_text() {
    let shown = |text: &str| -> Vec<String> {
        values(text)
            .iter()
            .map(|value| value.to_string().trim().to_owned())
            .collect()
    };
    assert_eq!(shown("15"), ["15", "\"15\""]);
    assert_eq!(shown(" true "), ["true", "\"true\""]);
    assert_eq!(
        shown("[\"Admin\", 6]"),
        ["[\"Admin\", 6]", "'[\"Admin\", 6]'"]
    );
    assert_eq!(
        shown("{ channel = 22 }"),
        ["{ channel = 22 }", "\"{ channel = 22 }\""]
    );
    assert_eq!(shown("\"quoted\""), ["\"quoted\"", "'\"quoted\"'"]);
    assert_eq!(shown("MusicBot"), ["\"MusicBot\""]);
    assert_eq!(shown("{default}"), ["\"{default}\""]);
    assert_eq!(shown("15m"), ["\"15m\""]);
}
