//! The file of one bot, `bots/botN.toml` next to the config. The keys of `Scope::Bot` it
//! sets override `config.toml` for that bot.

use std::{borrow::Cow, fmt, num::NonZeroU8, str::FromStr};

use toml::{Table, Value};

use super::{
    Config,
    keys::{self, Scope},
    validate::NICKNAME_LEN,
};
use crate::template::{Placeholder, Template};

/// The folder of the files of the bots, next to the config.
pub const BOTS_DIR: &str = "bots";

/// A bot of the fleet, `bot1` and up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BotNumber(NonZeroU8);

impl BotNumber {
    pub const FIRST: Self = Self(NonZeroU8::MIN);

    /// The bots of a fleet of `bots`, from `bot1`.
    pub fn all(bots: NonZeroU8) -> impl Iterator<Item = Self> {
        (1..=bots.get()).filter_map(NonZeroU8::new).map(Self::from)
    }

    /// The name of its file, `botN.toml`.
    pub fn file_name(self) -> String {
        format!("{self}.toml")
    }

    /// Its number, `2` for `bot2`, the value of `{id}`.
    pub fn get(self) -> u8 {
        self.0.get()
    }
}

/// The texts of `config` that may hold only `{id}` filled in for `bot`: the nickname and
/// description of `[teamspeak]` and the disconnect message. A bot after the first without a
/// nickname of its own and without `{id}` in it gets the nickname with its number, see
/// `numbered`. `config` is validated, so every text parses and holds no other placeholder.
pub fn fill_texts(config: &mut Config, bot: BotNumber, own_nickname: bool) {
    let id = bot.get().to_string();
    let parse = |text: &str| -> Template { text.parse().expect("the config is validated") };
    let fill = |text: &str| {
        parse(text).render(|placeholder| match placeholder {
            Placeholder::Id => Cow::Borrowed(id.as_str()),
            other => unreachable!("validation allows only {{id}} here, not {other:?}"),
        })
    };
    let has_id = parse(&config.teamspeak.nickname)
        .placeholders()
        .any(|placeholder| placeholder == Placeholder::Id);
    config.teamspeak.nickname = fill(&config.teamspeak.nickname);
    if bot != BotNumber::FIRST && !own_nickname && !has_id {
        config.teamspeak.nickname = numbered(&config.teamspeak.nickname, bot);
    }
    config.teamspeak.description = fill(&config.teamspeak.description);
    if let Some(message) = &mut config.events.on_disconnect.message {
        *message = fill(message);
    }
}

/// `nickname` with the number of `bot`, `MusicBot 2`, cut so it stays a valid nickname.
pub fn numbered(nickname: &str, bot: BotNumber) -> String {
    let number = format!(" {}", bot.0);
    let room = NICKNAME_LEN.end() - number.len();
    let cut: String = nickname.chars().take(room).collect();
    format!("{}{number}", cut.trim_end())
}

impl From<NonZeroU8> for BotNumber {
    fn from(number: NonZeroU8) -> Self {
        Self(number)
    }
}

impl fmt::Display for BotNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "bot{}", self.0)
    }
}

/// `bot2`, in any case, or `2`.
impl FromStr for BotNumber {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, ()> {
        let digits = match name.get(..3) {
            Some(prefix) if prefix.eq_ignore_ascii_case("bot") => &name[3..],
            _ => name,
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        digits.parse().map(Self).map_err(|_| ())
    }
}

/// The first key set in the file of a bot that only `config.toml` may set.
pub fn shared_key(own: &Table) -> Option<String> {
    let mut names = Vec::new();
    collect(own, "", &mut names);
    names.into_iter().find_map(|name| match keys::find(&name) {
        Some((key, cut)) if key.scope == Scope::Fleet => Some(cut.to_owned()),
        Some(_) => None,
        None => Some(name),
    })
}

/// Every value by its dotted name, tables are opened.
fn collect(table: &Table, prefix: &str, names: &mut Vec<String>) {
    for (name, value) in table {
        let name = format!("{prefix}{name}");
        match value {
            Value::Table(inner) => collect(inner, &format!("{name}."), names),
            _ => names.push(name),
        }
    }
}

/// `base` with the values of the file of a bot over it. Sections are merged key by key.
/// An event section replaces the whole section of `base`, as a written event section has
/// only the actions it lists.
pub fn merge(base: &mut Table, own: Table) {
    merge_at(base, own, "");
}

fn merge_at(base: &mut Table, own: Table, prefix: &str) {
    for (name, value) in own {
        let path = format!("{prefix}{name}");
        match (base.get_mut(&name), value) {
            (Some(Value::Table(inner)), Value::Table(over)) if is_merged(&path) => {
                merge_at(inner, over, &format!("{path}."));
            }
            (_, value) => {
                base.insert(name, value);
            }
        }
    }
}

/// Whether the section `path` is merged key by key, see `merge`.
fn is_merged(path: &str) -> bool {
    keys::is_section(path) && !path.starts_with("events.")
}

/// Whether the file of a bot, `own`, keeps its own value of `key` over `config.toml`: it
/// sets the key, or a section that `merge` takes whole.
pub fn has_own_value(own: &Table, key: &str) -> bool {
    let mut table = own;
    let mut path = String::new();
    for part in key.split('.') {
        path.push_str(part);
        match table.get(part) {
            Some(Value::Table(inner)) if is_merged(&path) => table = inner,
            Some(_) => return true,
            None => return false,
        }
        path.push('.');
    }
    false
}

/// `own`, the text of the file of a bot, with the section of the event of `key` from
/// `base`, the config file, added when `own` does not have it yet. A key set alone in the
/// file of the bot would make its section, which replaces the whole section of `base`, see
/// `merge`. Any other `key`, or a text that is not TOML, gives `own` as it is.
pub fn with_event_section(own: &str, base: &Config, key: &str) -> String {
    let Some(trigger) = key
        .strip_prefix("events.")
        .and_then(|rest| rest.split('.').next())
    else {
        return own.to_owned();
    };
    let has_it = own.parse::<Table>().map_or(true, |own| {
        has_own_value(&own, &format!("events.{trigger}"))
    });
    // A `Config` always serializes, see `keys::tree`.
    let tree = Table::try_from(base).expect("a config serializes to TOML");
    let section = tree
        .get("events")
        .and_then(|events| events.get(trigger))
        .cloned();
    let (false, Some(section)) = (has_it, section) else {
        return own.to_owned();
    };
    let events = Table::from_iter([(trigger.to_owned(), section)]);
    let added = toml::to_string(&Table::from_iter([(
        "events".to_owned(),
        Value::Table(events),
    )]))
    .expect("a table serializes to TOML");
    let own = own.trim_end();
    if own.is_empty() {
        added
    } else {
        format!("{own}\n\n{added}")
    }
}
