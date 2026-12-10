use std::path::PathBuf;

use super::validate::ValidationError;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid config path {path}")]
    InvalidPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("config file not found: {path}, `sudo tsmusic setup` creates {default}", default = super::DEFAULT_FILE)]
    NotFound { path: PathBuf },

    /// The config belongs to root and the bot's group, another user running a command by
    /// hand gets this.
    #[error(
        "cannot read {path}, permission denied: run the command as the bot's user, \
         `sudo -u {user} tsmusic ...`, or check the owner and the mode of the file",
        user = crate::cli::setup::SERVICE
    )]
    NoAccess { path: PathBuf },

    #[error("cannot read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid config file {path}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("{key} in {path} is the same for all bots, set it in the config file")]
    Shared { path: PathBuf, key: String },

    #[error("invalid config file {path}")]
    Invalid {
        path: PathBuf,
        #[source]
        source: ValidationError,
    },

    /// The file of a bot and the config file are valid alone, but not together.
    #[error("invalid config file {path} with {base}")]
    InvalidTogether {
        path: PathBuf,
        base: PathBuf,
        #[source]
        source: ValidationError,
    },
}

pub type ConfigResult<T> = Result<T, ConfigError>;
