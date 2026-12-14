//! Every key of the config file and what a change of it needs: applied while the bot runs,
//! or only after a restart. Reloading the file takes the live keys and keeps the others
//! as they were, so the running config always says what the bot does.
//!
//! Works on the config as a TOML tree: `reload` compares two trees key by key, `get` and
//! `list` show the values as TOML for `!config`.

use std::collections::{BTreeMap, BTreeSet};

use toml::{Table, Value};

use super::{Config, Trigger};

/// When a change of a key takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// Right after a reload.
    Live,
    /// After a restart of the bot, a reload keeps the running value.
    Restart,
    /// Never, the bot does not use the key yet. Taken like a live key so a later version
    /// finds the value set.
    Unused,
}

/// Who may change a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The file, and admins with `!config set`.
    Chat,
    /// Only the file: the key names a file or a program, which an admin on the chat should
    /// not be able to point anywhere on the server.
    FileOnly,
}

/// Where a key is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// In `config.toml`, the same for all bots.
    Fleet,
    /// In `config.toml` for all bots, and in the file of a bot for that bot.
    Bot,
}

/// A key of the config file. `*` in a name stands for the section of a `Trigger`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub name: &'static str,
    pub apply: Apply,
    pub change: Change,
    pub scope: Scope,
}

const fn key(name: &'static str, apply: Apply) -> Key {
    Key {
        name,
        apply,
        change: Change::Chat,
        scope: Scope::Fleet,
    }
}

const fn live(name: &'static str) -> Key {
    key(name, Apply::Live)
}

const fn unused(name: &'static str) -> Key {
    key(name, Apply::Unused)
}

const fn restart(name: &'static str) -> Key {
    key(name, Apply::Restart)
}

impl Key {
    const fn file_only(self) -> Key {
        Key {
            change: Change::FileOnly,
            ..self
        }
    }

    const fn per_bot(self) -> Key {
        Key {
            scope: Scope::Bot,
            ..self
        }
    }
}

/// Every key, in the order of `config.example.toml`. A test keeps both in step.
pub const KEYS: &[Key] = &[
    restart("teamspeak.address"),
    live("teamspeak.nickname").per_bot(),
    live("teamspeak.description").per_bot(),
    restart("teamspeak.identity_file").file_only(),
    live("teamspeak.home_channel").per_bot(),
    live("teamspeak.avatar").file_only().per_bot(),
    live("audio.bitrate"),
    live("audio.complexity"),
    restart("audio.start_buffer"),
    restart("audio.max_buffer"),
    live("audio.default_volume").per_bot(),
    live("audio.max_volume").per_bot(),
    unused("audio.pause_release_after"),
    live("events.on_disconnect.message").per_bot(),
    live("events.*.delay").per_bot(),
    live("events.*.set_volume").per_bot(),
    live("events.*.message").per_bot(),
    live("events.*.avatar").per_bot(),
    live("events.*.sound").file_only().per_bot(),
    live("events.*.move_to").per_bot(),
    live("events.*.description").per_bot(),
    live("events.*.nickname").per_bot(),
    live("queue.max_len").per_bot(),
    live("queue.show_page_size").per_bot(),
    live("permissions.admin_groups").per_bot(),
    live("permissions.blocked_groups").per_bot(),
    live("sources.default").per_bot(),
    live("sources.max_playlist_len"),
    restart("sources.max_parallel_lookups"),
    live("sources.search_results"),
    live("sources.youtube.player_clients"),
    live("sources.youtube.cookies_file").file_only(),
    live("sources.local.music_dir").file_only(),
    restart("paths.state_dir").file_only(),
    restart("paths.secrets_file").file_only(),
    live("paths.ffmpeg_path").file_only(),
    live("paths.yt_dlp_path").file_only(),
    live("logging.level"),
    restart("logging.metrics_interval"),
    live("fleet.bots"),
    live("fleet.ready"),
    live("fleet.leave_after"),
];

/// The key `name` belongs to, with `name` cut to its length: a part of a value, like
/// `events.on_idle.move_to.channel`, belongs to `events.on_idle.move_to`.
pub fn find(name: &str) -> Option<(&'static Key, &str)> {
    KEYS.iter()
        .find_map(|key| matched_len(key.name, name).map(|len| (key, &name[..len])))
}

/// Whether `name` is a section that holds keys, like `events` or `events.on_join`.
pub fn is_section(name: &str) -> bool {
    let depth = name.split('.').count();
    KEYS.iter().any(|key| {
        key.name
            .match_indices('.')
            .nth(depth - 1)
            .is_some_and(|(at, _)| matched_len(&key.name[..at], name) == Some(name.len()))
    })
}

/// How much of `name` the parts of `pattern` match, `None` when they do not.
fn matched_len(pattern: &str, name: &str) -> Option<usize> {
    let mut parts = name.split('.');
    let mut len = 0;
    for (i, want) in pattern.split('.').enumerate() {
        let part = parts.next()?;
        let matches = if want == "*" {
            Trigger::ALL.iter().any(|trigger| trigger.name() == part)
        } else {
            want == part
        };
        if !matches {
            return None;
        }
        len += part.len() + usize::from(i > 0);
    }
    Some(len)
}

/// A reloaded config and the keys that changed.
#[derive(Debug)]
pub struct Reload {
    /// The new file with the keys that need a restart as they were.
    pub config: Config,
    /// Changed and applied, sorted.
    pub live: Vec<String>,
    /// Changed in the file, applied after a restart, sorted.
    pub restart: Vec<String>,
    /// Changed and taken, but not used by the bot yet, sorted.
    pub unused: Vec<String>,
}

/// `new`, read from the file, with the keys that need a restart taken from `old`, and the
/// values that do not come from the file kept from `old`: the proxy of `secrets.toml`. The
/// admins of the fleet, also not in the file, come from `new`, they are live.
pub fn reload(old: &Config, new: Config) -> Result<Reload, toml::de::Error> {
    let fleet_admins = new.permissions.fleet_admin_groups.clone();
    let old_tree = tree(old);
    let mut new_tree = tree(&new);
    let (old_values, new_values) = (flatten(&old_tree), flatten(&new_tree));

    // Sets, a key with several changed parts is named once, and in order.
    let mut live = BTreeSet::new();
    let mut restart = BTreeSet::new();
    let mut unused = BTreeSet::new();
    let names = old_values.keys().chain(new_values.keys());
    for name in names {
        if old_values.get(name) == new_values.get(name) {
            continue;
        }
        // A key missing from the table is safest left for a restart.
        let (apply, key) = match find(name) {
            Some((key, cut)) => (key.apply, cut.to_owned()),
            None => (Apply::Restart, name.clone()),
        };
        match apply {
            Apply::Live => live.insert(key),
            Apply::Restart => restart.insert(key),
            Apply::Unused => unused.insert(key),
        };
    }
    let mut config: Config = if restart.is_empty() {
        new
    } else {
        for key in &restart {
            copy_value(&old_tree, &mut new_tree, key);
        }
        Value::Table(new_tree).try_into()?
    };
    // These two are not in the TOML tree, so not compared above, and lost when it is built
    // again.
    config.sources.youtube.proxy = old.sources.youtube.proxy.clone();
    if old.permissions.fleet_admin_groups != fleet_admins {
        live.insert("permissions.admin_groups".to_owned());
    }
    config.permissions.fleet_admin_groups = fleet_admins;
    Ok(Reload {
        config,
        live: live.into_iter().collect(),
        restart: restart.into_iter().collect(),
        unused: unused.into_iter().collect(),
    })
}

/// The value of `key` as TOML. `Ok(None)` for a known key that is not set.
pub fn get(config: &Config, key: &str) -> Result<Option<String>, Lookup> {
    let tree = tree(config);
    let known = find(key).is_some_and(|(_, cut)| cut == key);
    match value_at(&tree, key) {
        // An inline table like `move_to = { channel = 22 }` is a value of a key.
        Some(Value::Table(_)) if !known => Err(Lookup::Section),
        Some(value) => Ok(Some(value.to_string())),
        None if known => Ok(None),
        None => Err(Lookup::Unknown),
    }
}

/// The keys of `section` as `key = value`, and its sections by name. The top level for
/// an empty `section`.
pub fn list(config: &Config, section: &str) -> Result<Vec<String>, Lookup> {
    let tree = tree(config);
    let (table, prefix) = if section.is_empty() {
        (&tree, String::new())
    } else {
        match value_at(&tree, section) {
            Some(Value::Table(table)) => (table, format!("{section}.")),
            Some(_) => return Err(Lookup::Value),
            None => return Err(Lookup::Unknown),
        }
    };
    Ok(table
        .iter()
        .map(|(name, value)| match value {
            // An inline table like `move_to = { channel = 22 }` is a value.
            Value::Table(_) if find(&format!("{prefix}{name}")).is_none() => {
                format!("[{prefix}{name}]")
            }
            value => format!("{name} = {value}"),
        })
        .collect())
}

/// Why `get` or `list` found nothing to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup {
    Unknown,
    /// `get` of a section, it takes a key.
    Section,
    /// `list` of a key, it takes a section.
    Value,
}

/// The config as a TOML table. Unset optional keys are left out.
fn tree(config: &Config) -> Table {
    // A `Config` always serializes: every field has a TOML form, `Config::default` and
    // `config.example.toml` are tested to round-trip.
    Table::try_from(config).expect("a config serializes to TOML")
}

/// Every value by its dotted name, borrowed from `table`. Tables are opened, arrays are
/// one value.
fn flatten(table: &Table) -> BTreeMap<String, &Value> {
    let mut values = BTreeMap::new();
    flatten_into(table, "", &mut values);
    values
}

fn flatten_into<'a>(table: &'a Table, prefix: &str, values: &mut BTreeMap<String, &'a Value>) {
    for (name, value) in table {
        let name = format!("{prefix}{name}");
        match value {
            Value::Table(inner) => flatten_into(inner, &format!("{name}."), values),
            value => {
                values.insert(name, value);
            }
        }
    }
}

fn value_at<'a>(table: &'a Table, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let mut value = table.get(parts.next()?)?;
    for part in parts {
        value = value.as_table()?.get(part)?;
    }
    Some(value)
}

/// Sets `key` in `to` as it is in `from`, or removes it when `from` does not have it.
fn copy_value(from: &Table, to: &mut Table, key: &str) {
    let (path, last) = key.rsplit_once('.').unwrap_or(("", key));
    let mut table = to;
    for part in path.split('.').filter(|part| !part.is_empty()) {
        let entry = table
            .entry(part.to_string())
            .or_insert_with(|| Value::Table(Table::new()));
        let Value::Table(inner) = entry else {
            return;
        };
        table = inner;
    }
    match value_at(from, key) {
        Some(value) => {
            table.insert(last.to_string(), value.clone());
        }
        None => {
            table.remove(last);
        }
    }
}
