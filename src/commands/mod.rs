//! Chat command parser: `!play`, `!pause`, `!queue`, `!config` and the others, each at the
//! top level.
//!
//! Turns message text into a `Command` with flags (`--source`, `--track|--album|--playlist`)
//! and returns readable usage errors. Does not execute commands or check permissions.

mod error;

pub use error::CommandError;

use std::{num::NonZeroUsize, ops::RangeInclusive};

use crate::{
    config::{BotNumber, SourceKind, Volume},
    sources::{QueryType, SearchKind, parse_query},
};

pub type CommandResult = Result<Command, CommandError>;

const COMMANDS: [&str; 15] = [
    "!play", "!search", "!pick", "!pause", "!resume", "!next", "!skip", "!current", "!queue",
    "!volume", "!summon", "!bot", "!ping", "!config", "!help",
];

const QUEUE_COMMANDS: &str = "!queue [page]|remove|jump|clear|help";
const CONFIG_COMMANDS: &str = "!config list|get|set|reload|help";

const PLAY_USAGE: &str = "!play <link> | [--track|--album|--playlist] [--source <name>] <phrase>";
const SEARCH_USAGE: &str = "!search [--track|--album|--playlist] [--source <name>] <phrase>";
const PICK_USAGE: &str = "!pick <number>";
const VOLUME_USAGE: &str = "!volume [0-100]";
const SUMMON_USAGE: &str = "!summon [number]";
const BOT_USAGE: &str = "!bot list";
const SHOW_USAGE: &str = "!queue [page]";
const REMOVE_USAGE: &str = "!queue remove <number>|<from>..<to>|last|<name>";
const JUMP_USAGE: &str = "!queue jump <number>";
const LIST_USAGE: &str = "!config list [section]";
const GET_USAGE: &str = "!config get <section.key>";
const SET_USAGE: &str = "!config set [--all] <section.key> <value>";

// Help texts repeat the `*_USAGE` lines, a test checks that they stay the same.
// One line per command, well under the 1024 character limit of a TeamSpeak message.
/// `!help`: every command, the ones with more to say point to their own help.
const GENERAL_HELP: &str = "\
Available commands:
!play <link> | [--track|--album|--playlist] [--source <name>] <phrase> - add to the queue, see !play --help
!search [--track|--album|--playlist] [--source <name>] <phrase> - list songs, albums, playlists or radio stations to choose from
!pick <number> - add one from your last !search to the queue
!pause - pause what is playing
!resume - continue playing
!next|!skip - skip to the next in the queue
!current - show what is playing
!queue [page] - list the queue
!queue remove <number>|<from>..<to>|last|<name> - remove from the queue, see !queue help
!queue jump <number> - skip to that song, the ones before it leave the queue
!queue clear - remove everything
!volume [0-100] - show or set the volume
!summon [number] - bring the bot to your channel, another free one when it is busy, or the bot of that number
!bot list - show the bots and which of them are free
!ping - check that the bot answers
!config list|get|set|reload - settings, admins only, see !config help";

const PLAY_HELP: &str = "\
usage: !play <link> | [--track|--album|--playlist] [--source <name>] <phrase>
A link plays what it points to and takes no flags, a phrase is searched.
--source youtube|soundcloud|local|radio - where to search, default from the config
--track|--album|--playlist - what a phrase looks for, default --track";

const QUEUE_HELP: &str = "\
Available commands:
!queue [page] - list the queue
!queue remove <number>|<from>..<to>|last|<name> - remove by the number in !queue, the numbers from one to the other, the last one, or by a part of the name
!queue jump <number> - skip to the song with that number, the ones before it leave the queue
!queue clear - remove everything";

const CONFIG_HELP: &str = "\
Available commands:
!config list [section] - show the settings
!config get <section.key> - show one setting
!config set [--all] <section.key> <value> - change a setting and save it, with --all for every bot that has no value of its own
!config reload - read the config files again";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// `!ping`, a liveness check.
    Ping,
    /// `!help`, `!queue help`, `!config` and the like. The text is the chat reply.
    Help(&'static str),
    /// `!play <link>`, or `!play [flags] <phrase>`.
    Add {
        /// A link or a search phrase, `sources` decides which.
        query: QueryType,
        /// Always `None` for a link. For a phrase `None` means `sources.default`.
        source: Option<SourceKind>,
        /// Always the default for a link, it carries its own type.
        kind: SearchKind,
    },
    /// `!search [flags] <phrase>`.
    Search {
        phrase: String,
        /// `None` means `sources.default`.
        source: Option<SourceKind>,
        kind: SearchKind,
    },
    /// `!pick <number>`, counted from 1 as shown by `!search`.
    Pick { number: NonZeroUsize },
    /// `!pause`.
    Pause,
    /// `!resume`.
    Resume,
    /// `!next`, `!skip`.
    Next,
    /// `!current`.
    Current,
    /// `!volume [0-100]`, `None` shows the current volume. Applies to everything played.
    Volume(Option<Volume>),
    /// `!queue [page]`. Pages count from 1.
    QueueShow { page: NonZeroUsize },
    /// `!queue remove <number>|<from>..<to>|last|<name>`.
    QueueRemove { position: QueuePosition },
    /// `!queue jump <number>`, counted from 1 as shown by `!queue`.
    QueueJump { position: NonZeroUsize },
    /// `!queue clear`.
    QueueClear,
    /// `!summon [number]`, `None` for the bot sent to, or a free one.
    Summon(Option<BotNumber>),
    /// `!bot list`.
    BotList,
    /// `!config list [section]`.
    ConfigList { section: Option<String> },
    /// `!config get <section.key>`.
    ConfigGet { key: String },
    /// `!config set [--all] <section.key> <value>`, the value may contain spaces. `all`
    /// sets a key of a bot in the config file, for every bot without its own value.
    ConfigSet {
        key: String,
        value: String,
        all: bool,
    },
    /// `!config reload`.
    ConfigReload,
}

/// A song in the queue, as given to `!queue remove`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuePosition {
    /// As shown by `!queue`, counted from 1.
    Number(NonZeroUsize),
    /// From the first number to the second, both removed. The first is never bigger.
    Range(RangeInclusive<NonZeroUsize>),
    /// The song at the end of the queue.
    Last,
    /// A part of the name of one song, in any case. Several matches remove nothing.
    Name(String),
}

impl Command {
    /// `None`: not a command at all (normal chat), the bot stays silent.
    /// `Some(Err)`: a command of this bot used wrongly, the bot answers with the error.
    pub fn parse(text: &str) -> Option<CommandResult> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let (first, rest) = words.split_first()?;
        let result = match *first {
            "!play" => parse_play(rest),
            "!search" => parse_search(rest),
            "!pick" => parse_pick(rest),
            "!pause" => bare(rest, Command::Pause, "!pause"),
            "!resume" => bare(rest, Command::Resume, "!resume"),
            "!next" | "!skip" => bare(rest, Command::Next, "!next|!skip"),
            "!current" => bare(rest, Command::Current, "!current"),
            "!queue" => parse_queue(rest),
            "!volume" => parse_volume(rest),
            "!summon" => parse_summon(rest),
            "!bot" => parse_bot(rest),
            "!ping" => bare(rest, Command::Ping, "!ping"),
            "!config" => parse_config(rest),
            // Extra words are ignored, `!help me` should still help.
            "!help" => Ok(Command::Help(GENERAL_HELP)),
            _ => return suggest(first).map(|command| Err(CommandError::DidYouMean(command))),
        };
        Some(result)
    }
}

/// A command that takes no words after it.
fn bare(words: &[&str], command: Command, usage: &'static str) -> CommandResult {
    if words.is_empty() {
        Ok(command)
    } else {
        Err(CommandError::Usage(usage))
    }
}

/// `!summon`, `!summon bot2` or `!summon 2`.
fn parse_summon(words: &[&str]) -> CommandResult {
    match words {
        [] => Ok(Command::Summon(None)),
        [name] => name
            .parse::<BotNumber>()
            .map(|number| Command::Summon(Some(number)))
            .map_err(|()| CommandError::Usage(SUMMON_USAGE)),
        _ => Err(CommandError::Usage(SUMMON_USAGE)),
    }
}

fn parse_bot(words: &[&str]) -> CommandResult {
    match words {
        ["list"] => Ok(Command::BotList),
        _ => Err(CommandError::Usage(BOT_USAGE)),
    }
}

/// A command at most one typo away from `word`, so a mistyped command gets an answer.
/// Words further away from every command stay ignored.
fn suggest(word: &str) -> Option<&'static str> {
    if !word.starts_with('!') {
        return None;
    }
    // Lowercase, so `!Play` is answered too.
    let word = word.to_lowercase();
    COMMANDS
        .into_iter()
        .find(|command| typo_distance(&word, command) <= 1)
}

/// Edits needed to turn `a` into `b`: insert, delete or replace a character, or swap two
/// neighbours (`!snog`), each counts as 1. Counted in characters, not bytes.
fn typo_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Only three rows of the table are needed: two back for swaps, the previous and the current.
    let mut two_back = vec![0; b.len() + 1];
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut current = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let replace = usize::from(a[i - 1] != b[j - 1]);
            current[j] = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + replace);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                current[j] = current[j].min(two_back[j - 2] + 1);
            }
        }
        two_back = std::mem::replace(&mut previous, current);
    }
    previous[b.len()]
}

/// The flags of `!play` and `!search`, before the phrase.
enum Flags<'a> {
    /// `--help` came before the phrase.
    Help,
    Phrase {
        source: Option<SourceKind>,
        kind: Option<SearchKind>,
        /// The words of the phrase.
        words: &'a [&'a str],
    },
}

/// Flags come before the phrase, in any order. The phrase starts at the first word
/// that is not a flag. Any other `--` word must be a kind flag, so a typo is an error,
/// not part of the phrase.
fn parse_flags<'a>(mut words: &'a [&'a str]) -> Result<Flags<'a>, CommandError> {
    let mut source = None;
    let mut kind = None;
    loop {
        match words {
            ["--source", name, tail @ ..] => {
                let parsed = source_kind(name)
                    .ok_or_else(|| CommandError::UnknownSource(name.to_string()))?;
                if source.replace(parsed).is_some() {
                    return Err(CommandError::RepeatedFlag("--source"));
                }
                words = tail;
            }
            ["--source"] => return Err(CommandError::MissingValue("--source")),
            // Only before the phrase, so `!play the beatles --help` is a search.
            ["--help", ..] => return Ok(Flags::Help),
            [flag, tail @ ..] if flag.starts_with("--") => {
                let parsed =
                    search_kind(flag).ok_or_else(|| CommandError::UnknownFlag(flag.to_string()))?;
                if kind.replace(parsed).is_some() {
                    return Err(CommandError::ConflictingKinds);
                }
                words = tail;
            }
            _ => {
                return Ok(Flags::Phrase {
                    source,
                    kind,
                    words,
                });
            }
        }
    }
}

fn parse_play(words: &[&str]) -> CommandResult {
    // Like `!queue help`. One word is a short search, `!play --track help` still runs it.
    if words == ["help"] {
        return Ok(Command::Help(PLAY_HELP));
    }
    let Flags::Phrase {
        source,
        kind,
        words,
    } = parse_flags(words)?
    else {
        return Ok(Command::Help(PLAY_HELP));
    };

    let text = words.join(" ");
    let text = strip_bbcode(&text).trim();
    if text.is_empty() {
        return Err(CommandError::Usage(PLAY_USAGE));
    }
    if flag_after_link(words) {
        return Err(CommandError::FlagsWithLink);
    }
    match parse_query(text) {
        QueryType::Link(_) if source.is_some() || kind.is_some() => {
            Err(CommandError::FlagsWithLink)
        }
        query => Ok(Command::Add {
            query,
            source,
            kind: kind.unwrap_or_default(),
        }),
    }
}

/// The flags of `!play`, then a phrase. A link is refused, it plays with `!play`.
fn parse_search(words: &[&str]) -> CommandResult {
    let Flags::Phrase {
        source,
        kind,
        words,
    } = parse_flags(words)?
    else {
        return Err(CommandError::Usage(SEARCH_USAGE));
    };
    let text = words.join(" ");
    let phrase = strip_bbcode(&text).trim();
    if phrase.is_empty() {
        return Err(CommandError::Usage(SEARCH_USAGE));
    }
    match parse_query(phrase) {
        QueryType::Link(_) => Err(CommandError::SearchLink),
        QueryType::Phrase(phrase) => Ok(Command::Search {
            phrase,
            source,
            kind: kind.unwrap_or_default(),
        }),
    }
}

/// One number as `!search` shows it, `2`, `#2` or `2.`.
fn parse_pick(words: &[&str]) -> CommandResult {
    match words {
        [position] if looks_like_number(position) => Ok(Command::Pick {
            number: number(position)?,
        }),
        _ => Err(CommandError::Usage(PICK_USAGE)),
    }
}

/// A link followed by a flag. The whole text would be searched as a phrase, flag and all.
fn flag_after_link(words: &[&str]) -> bool {
    let Some(flag) = words.iter().position(|word| word.starts_with("--")) else {
        return false;
    };
    let before = words[..flag].join(" ");
    matches!(
        parse_query(strip_bbcode(&before).trim()),
        QueryType::Link(_)
    )
}

/// Removes the `[URL]` tag that TeamSpeak 3 puts around a link filling the whole text.
/// `[URL=link]text[/URL]` gives the link, not the text shown in the chat.
fn strip_bbcode(text: &str) -> &str {
    let Some(inner) = strip_suffix_ignore_case(text, "[/url]") else {
        return text;
    };
    if let Some(link) = strip_prefix_ignore_case(inner, "[url]") {
        return link;
    }
    if let Some((link, _)) =
        strip_prefix_ignore_case(inner, "[url=").and_then(|rest| rest.split_once(']'))
    {
        return link;
    }
    text
}

/// `get` returns `None` instead of panicking when the cut falls inside a multi-byte character.
fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn strip_suffix_ignore_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let start = text.len().checked_sub(suffix.len())?;
    let tail = text.get(start..)?;
    tail.eq_ignore_ascii_case(suffix).then(|| &text[..start])
}

fn parse_queue(words: &[&str]) -> CommandResult {
    match words {
        [] => Ok(Command::QueueShow {
            page: NonZeroUsize::MIN,
        }),
        ["help" | "--help"] => Ok(Command::Help(QUEUE_HELP)),
        [page] if looks_like_number(page) => Ok(Command::QueueShow {
            page: number(page)?,
        }),
        [page, ..] if looks_like_number(page) => Err(CommandError::Usage(SHOW_USAGE)),
        ["remove"] => Err(CommandError::Usage(REMOVE_USAGE)),
        // In any case, the search for a name would find songs like "Last Christmas".
        ["remove", last] if last.eq_ignore_ascii_case("last") => Ok(Command::QueueRemove {
            position: QueuePosition::Last,
        }),
        ["remove", position] if looks_like_number(position) => Ok(Command::QueueRemove {
            position: QueuePosition::Number(number(position)?),
        }),
        ["remove", range] if looks_like_range(range) => Ok(Command::QueueRemove {
            position: QueuePosition::Range(position_range(range)?),
        }),
        ["remove", positions @ ..]
            if positions
                .iter()
                .all(|word| looks_like_number(word) || looks_like_range(word)) =>
        {
            Err(CommandError::Usage(REMOVE_USAGE))
        }
        ["remove", name @ ..] => Ok(Command::QueueRemove {
            position: QueuePosition::Name(name.join(" ")),
        }),
        ["jump", position] if looks_like_number(position) => Ok(Command::QueueJump {
            position: number(position)?,
        }),
        ["jump", ..] => Err(CommandError::Usage(JUMP_USAGE)),
        ["clear"] => Ok(Command::QueueClear),
        _ => Err(CommandError::UnknownCommand(QUEUE_COMMANDS)),
    }
}

fn parse_volume(words: &[&str]) -> CommandResult {
    match words {
        [] => Ok(Command::Volume(None)),
        [percent] => volume(percent).map(|volume| Command::Volume(Some(volume))),
        _ => Err(CommandError::Usage(VOLUME_USAGE)),
    }
}

fn parse_config(words: &[&str]) -> CommandResult {
    match words {
        [] | ["help" | "--help"] => Ok(Command::Help(CONFIG_HELP)),
        ["list"] => Ok(Command::ConfigList { section: None }),
        ["list", section] => Ok(Command::ConfigList {
            section: Some(section.to_string()),
        }),
        ["list", ..] => Err(CommandError::Usage(LIST_USAGE)),
        ["get", key] => Ok(Command::ConfigGet {
            key: key.to_string(),
        }),
        ["get", ..] => Err(CommandError::Usage(GET_USAGE)),
        ["set", "--all", rest @ ..] => parse_set(rest, true),
        ["set", rest @ ..] => parse_set(rest, false),
        ["reload"] => Ok(Command::ConfigReload),
        _ => Err(CommandError::UnknownCommand(CONFIG_COMMANDS)),
    }
}

/// The key and the value of `!config set`, after `--all`.
fn parse_set(words: &[&str], all: bool) -> CommandResult {
    match words {
        [key, value @ ..] if !value.is_empty() => Ok(Command::ConfigSet {
            key: key.to_string(),
            value: value.join(" "),
            all,
        }),
        _ => Err(CommandError::Usage(SET_USAGE)),
    }
}

impl Command {
    /// `!config` in any form: admins only, in a private message.
    pub fn is_config(&self) -> bool {
        matches!(
            self,
            Command::ConfigList { .. }
                | Command::ConfigGet { .. }
                | Command::ConfigSet { .. }
                | Command::ConfigReload
        )
    }
}

/// Case insensitive.
fn source_kind(name: &str) -> Option<SourceKind> {
    match name.to_ascii_lowercase().as_str() {
        "youtube" => Some(SourceKind::Youtube),
        "soundcloud" => Some(SourceKind::Soundcloud),
        "local" => Some(SourceKind::Local),
        "radio" => Some(SourceKind::Radio),
        // Not in the list of `UnknownSource`, it has no search: the lookup says so.
        "twitch" => Some(SourceKind::Twitch),
        _ => None,
    }
}

fn search_kind(flag: &str) -> Option<SearchKind> {
    match flag {
        "--track" => Some(SearchKind::Track),
        "--album" => Some(SearchKind::Album),
        "--playlist" => Some(SearchKind::Playlist),
        _ => None,
    }
}

/// 0-100, a `%` at the end is allowed. Anything else answers with the usage.
fn volume(text: &str) -> Result<Volume, CommandError> {
    text.strip_suffix('%')
        .unwrap_or(text)
        .parse()
        .ok()
        .and_then(Volume::new)
        .ok_or(CommandError::Usage(VOLUME_USAGE))
}

/// A position as people write it or copy it from `!queue`: `3`, `#3`, `3.` or `+3`. A minus
/// counts too, so `0` and `-1` are told to be no position instead of being searched as a name.
fn looks_like_number(text: &str) -> bool {
    let digits = digits(text);
    let digits = digits.strip_prefix('-').unwrap_or(digits);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

/// `text` without a `#` or `+` before the number and a `.` after it.
fn digits(text: &str) -> &str {
    let text = text.strip_prefix(['#', '+']).unwrap_or(text);
    text.strip_suffix('.').unwrap_or(text)
}

/// `2..5` split in its two sides, each a number as `looks_like_number` takes it.
fn range_sides(text: &str) -> Option<(&str, &str)> {
    text.split_once("..")
        .filter(|(from, to)| looks_like_number(from) && looks_like_number(to))
}

fn looks_like_range(text: &str) -> bool {
    range_sides(text).is_some()
}

/// The positions from `2..5`, a range going down is refused.
fn position_range(text: &str) -> Result<RangeInclusive<NonZeroUsize>, CommandError> {
    let (from, to) = range_sides(text).ok_or(CommandError::Usage(REMOVE_USAGE))?;
    let (from, to) = (number(from)?, number(to)?);
    if from > to {
        return Err(CommandError::ReversedRange { from, to });
    }
    Ok(from..=to)
}

/// A page or position, counted from 1.
fn number(text: &str) -> Result<NonZeroUsize, CommandError> {
    digits(text)
        .parse()
        .map_err(|_| CommandError::InvalidNumber(text.to_string()))
}

#[cfg(test)]
mod tests;
