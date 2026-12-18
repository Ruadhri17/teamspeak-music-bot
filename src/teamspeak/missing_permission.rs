//! Names of the permissions the server refuses the bot, for the log.
//!
//! The server names a missing permission only by its number, and TeamSpeak 6 numbers them
//! differently than TeamSpeak 3. Listing them needs `b_serverinstance_permission_list`,
//! which the usual groups of a bot lack, so the numbers of the permissions the commands of
//! the bot need are kept here.

use std::fmt;

/// How the server numbers its permissions, read from its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numbering {
    Ts3,
    Ts6,
}

impl Numbering {
    /// From `virtualserver_version`, e.g. `3.13.7 [Build: 1655727713]`. A TeamSpeak 3
    /// server before 3.13 numbers them differently again, it gets none.
    pub fn of(version: &str) -> Option<Self> {
        let mut parts = version
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .split('.');
        match (parts.next()?, parts.next()) {
            ("3", Some("13")) => Some(Self::Ts3),
            ("6", _) => Some(Self::Ts6),
            _ => None,
        }
    }

    /// The version the numbers of `KNOWN` were read from.
    fn source(self) -> &'static str {
        match self {
            Self::Ts3 => "TeamSpeak 3.13.8",
            Self::Ts6 => "TeamSpeak 6.0.0-beta15",
        }
    }
}

/// The permissions the commands of the bot need, with their numbers on the versions of
/// `Numbering::source`. Other versions may number some differently, so the log names
/// the version a name comes from.
const KNOWN: &[(&str, u32, u32)] = &[
    ("b_channel_join_permanent", 134, 138),
    ("b_channel_join_semi_permanent", 135, 139),
    ("b_channel_join_temporary", 136, 140),
    ("b_channel_join_ignore_password", 137, 141),
    ("b_channel_join_ignore_maxclients", 138, 142),
    ("i_channel_join_power", 139, 143),
    ("i_channel_subscribe_power", 141, 145),
    ("i_client_max_avatar_filesize", 178, 182),
    ("i_client_private_textmessage_power", 216, 221),
    ("b_client_server_textmessage_send", 218, 223),
    ("b_client_channel_textmessage_send", 219, 224),
    ("b_client_modify_own_description", 229, 234),
    ("b_ft_ignore_password", 233, 238),
    ("i_ft_file_upload_power", 235, 240),
    ("i_ft_quota_mb_upload_per_client", 248, 253),
];

/// A missing permission as the log shows it: always its number, its name when known.
pub struct Missing {
    id: u32,
    name: Option<(&'static str, Numbering)>,
}

impl Missing {
    pub fn new(id: u32, numbering: Option<Numbering>) -> Self {
        let name = numbering.and_then(|numbering| {
            KNOWN.iter().find_map(|&(name, ts3, ts6)| {
                let known = match numbering {
                    Numbering::Ts3 => ts3,
                    Numbering::Ts6 => ts6,
                };
                (known == id).then_some((name, numbering))
            })
        });
        Self { id, name }
    }
}

impl fmt::Display for Missing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name {
            Some((name, numbering)) => {
                write!(f, "{} ({name} in {})", self.id, numbering.source())
            }
            None => write!(f, "{}", self.id),
        }
    }
}
