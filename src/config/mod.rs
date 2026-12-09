//! Bot configuration loaded from `config.toml`.
//!
//! - `model`: sections, fields and defaults
//! - `values`: value types with built-in limits
//! - `duration`: durations written as text, `"1h 30m"`
//! - `location`: `ConfigLocation`, init, load and save of the file on disk
//! - `validate`: value ranges and other rules serde cannot check
//! - `keys`: every key and when a change of it applies, reloading, `get` and `list`
//! - `error`: `ConfigError` for the whole module

mod duration;
mod edit;
mod error;
pub mod keys;
mod location;
mod model;
mod validate;
mod values;

pub use error::{ConfigError, ConfigResult};
pub use location::{ConfigLocation, DEFAULT_FILE, TEMPLATE};
pub use model::*;
pub use values::{Bitrate, Complexity, Volume};

#[cfg(test)]
mod tests;
