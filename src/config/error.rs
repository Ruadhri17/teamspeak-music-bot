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

    #[error("{path} already exists, use --force to overwrite it")]
    AlreadyExists { path: PathBuf },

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

    #[error("cannot write {path}")]
    Write {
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

    #[error("invalid config file {path}")]
    Invalid {
        path: PathBuf,
        #[source]
        source: ValidationError,
    },
}

pub type ConfigResult<T> = Result<T, ConfigError>;
