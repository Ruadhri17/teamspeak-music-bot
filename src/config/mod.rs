//! Bot configuration loaded from `config.toml` and the files of the bots in `bots/`.
//!
//! - `model`: sections, fields and defaults
//! - `values`: value types with built-in limits
//! - `duration`: durations written as text, `"1h 30m"`
//! - `location`: `ConfigLocation`, load and save of the file on disk
//! - `bots`: the file of one bot laid over the config file
//! - `validate`: value ranges and other rules serde cannot check
//! - `keys`: every key and when a change of it applies, reloading, `get` and `list`
//! - `error`: `ConfigError` for the whole module

mod bots;
mod duration;
mod edit;
mod error;
pub mod keys;
mod location;
mod model;
mod validate;
mod values;

pub use bots::{BOTS_DIR, BotNumber};
pub use error::{ConfigError, ConfigResult};
pub use location::{ConfigLocation, DEFAULT_FILE, Edit, Reach, Set, TEMPLATE};
pub use model::*;
pub use validate::MAX_BOTS;
pub use values::{Bitrate, Complexity, Volume};

#[cfg(test)]
mod tests;
