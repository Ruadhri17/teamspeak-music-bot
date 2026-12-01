//! `!bot config set`: one key of the config file changed in its text with `toml_edit`, so the
//! comments, the order and the layout of the file stay as the admin wrote them.

use toml_edit::{DocumentMut, Item, Table, TableLike, TomlError, Value};

/// Why `set` could not change the text.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    #[error("the file is not valid TOML")]
    Parse(#[from] TomlError),
    #[error("{0} holds a value, not a section")]
    NotASection(String),
}

/// What a value typed on the chat may mean, in the order to try: the text as TOML (`15`,
/// `true`, `["Admin", 6]`, `{ channel = 22 }`, `"quoted"`), then the text as a plain string
/// (`MusicBot`, `15m`, `{default}`). The first that gives a valid config wins.
pub fn values(text: &str) -> Vec<Value> {
    let text = text.trim();
    text.parse::<Value>()
        .into_iter()
        .chain([Value::from(text)])
        .collect()
}

/// `document` with `key` (`section.name`, dotted) set to `value`. A missing section is
/// added. An existing value is replaced in place, the comments above it and at the end of
/// its line stay.
pub fn set(document: &str, key: &str, value: Value) -> Result<String, EditError> {
    let mut document = document.parse::<DocumentMut>()?;
    let (path, last) = key.rsplit_once('.').unwrap_or(("", key));
    let mut table = document.as_table_mut() as &mut dyn TableLike;
    for part in path.split('.').filter(|part| !part.is_empty()) {
        let item = table.entry(part).or_insert_with(|| {
            let mut section = Table::new();
            // Only `[events.on_party]` is written for a new key there, not also `[events]`.
            section.set_implicit(true);
            Item::Table(section)
        });
        table = item
            .as_table_like_mut()
            .ok_or_else(|| EditError::NotASection(part.to_owned()))?;
    }
    match table.get_mut(last) {
        Some(Item::Value(old)) => {
            let decor = std::mem::take(old.decor_mut());
            *old = value;
            *old.decor_mut() = decor;
        }
        _ => {
            table.insert(last, Item::Value(value));
        }
    }
    Ok(document.to_string())
}
