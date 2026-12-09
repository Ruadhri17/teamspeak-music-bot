//! Secrets and bot state files.
//!
//! - `mod.rs`: `Secrets` from `secrets.toml` or `$CREDENTIALS_DIRECTORY/secrets`
//!   (server password and home channel password as `SecretString`)
//! - `proxy`: the proxy of `yt-dlp`, a URL that may carry a password
//! - `identity`: the TS identity in `state_dir`, created on the first start
//! - `file`: owner and `0600` checks, atomic writes with restricted permissions

pub mod file;
pub mod identity;
mod proxy;

pub use proxy::Proxy;

use std::{
    fs,
    path::{Path, PathBuf},
};

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use tracing::{info, warn};

use file::FileError;

/// Name of the credential in `LoadCredentialEncrypted=secrets:...`.
pub const CREDENTIAL_NAME: &str = "secrets";

/// The extension of the encrypted secrets next to where the plain file would be.
pub const ENCRYPTED_EXTENSION: &str = "cred";

/// Never contains secret values, `toml` errors are not kept since they quote the file.
#[derive(Debug, thiserror::Error)]
pub enum SecretsError {
    #[error(transparent)]
    File(#[from] FileError),

    #[error("cannot read the systemd credential {path}")]
    Credential {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(
        "{} is encrypted for the systemd service and only the service reads it, \
         start the bot with `systemctl start tsmusic`",
        .0.display()
    )]
    Encrypted(PathBuf),

    #[error(
        "{} is encrypted, but the service does not get it, `sudo tsmusic setup` hands it over",
        .0.display()
    )]
    NotHandedOver(PathBuf),

    #[error("cannot check whether {path} exists")]
    Check {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid secrets file {path}, {location}")]
    Parse { path: PathBuf, location: String },
}

const EMPTY: &str = "must not be empty, remove the line instead";

/// A secret value that is never empty, checked while parsing.
#[derive(Deserialize, Debug)]
#[serde(try_from = "SecretString")]
pub struct Secret(SecretString);

impl TryFrom<SecretString> for Secret {
    type Error = &'static str;

    fn try_from(value: SecretString) -> Result<Self, Self::Error> {
        if value.expose_secret().trim().is_empty() {
            Err(EMPTY)
        } else {
            Ok(Self(value))
        }
    }
}

impl ExposeSecret<str> for Secret {
    fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }
}

/// Values entered by the admin. `Debug` is safe, `SecretString` prints `[REDACTED]`.
#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Secrets {
    pub teamspeak: TeamspeakSecrets,
    pub youtube: YoutubeSecrets,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct TeamspeakSecrets {
    pub server_password: Option<Secret>,
    pub channel_password: Option<Secret>,
}

#[derive(Deserialize, Default, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct YoutubeSecrets {
    /// Every `yt-dlp` run goes through it, `None` = a direct connection.
    pub proxy: Option<Proxy>,
}

impl Secrets {
    /// Reads `$CREDENTIALS_DIRECTORY/secrets` under systemd, otherwise `path`,
    /// which must be private to the bot's user. A missing `path` gives empty secrets, unless
    /// the encrypted `.cred` lies next to it.
    pub fn load(path: &Path) -> Result<Self, SecretsError> {
        let credentials = std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from);
        // systemd sets it for every service, also one without the credential.
        let under_systemd = std::env::var_os("INVOCATION_ID").is_some();
        Self::load_from(credentials.as_deref(), under_systemd, path)
    }

    /// `load` with the environment passed in, so tests do not touch it.
    fn load_from(
        credentials: Option<&Path>,
        under_systemd: bool,
        path: &Path,
    ) -> Result<Self, SecretsError> {
        if let Some(dir) = credentials {
            // systemd keeps credentials in a private read-only mount, no permission check.
            let credential = dir.join(CREDENTIAL_NAME);
            let text =
                fs::read_to_string(&credential).map_err(|source| SecretsError::Credential {
                    path: credential.clone(),
                    source,
                })?;
            if path.try_exists().unwrap_or(false) {
                warn!(
                    "{} is not read, the service reads the encrypted secrets, \
                     `sudo tsmusic secrets edit` changes them",
                    path.display()
                );
            }
            return Self::parse(&text, &credential);
        }

        match file::read_private(path)? {
            Some(text) => Self::parse(&text, path),
            None => {
                // Without it the bot would start without the passwords and the proxy.
                let encrypted = path.with_extension(ENCRYPTED_EXTENSION);
                match encrypted.try_exists() {
                    Ok(false) => {}
                    Ok(true) if under_systemd => {
                        return Err(SecretsError::NotHandedOver(encrypted));
                    }
                    Ok(true) => return Err(SecretsError::Encrypted(encrypted)),
                    Err(source) => {
                        return Err(SecretsError::Check {
                            path: encrypted,
                            source,
                        });
                    }
                }
                info!(
                    "no secrets file at {}, running without secrets",
                    path.display()
                );
                Ok(Self::default())
            }
        }
    }

    /// `text` as the secrets of `path`, which only names the file in the error.
    pub fn parse(text: &str, path: &Path) -> Result<Self, SecretsError> {
        toml::from_str(text).map_err(|err| {
            let line = file::error_line(text, &err);
            // Only our own messages are shown, other `toml` messages may quote the value.
            let location = if [EMPTY, proxy::INVALID].contains(&err.message()) {
                format!("{line}: {}", err.message())
            } else {
                line
            };
            SecretsError::Parse {
                path: path.to_path_buf(),
                location,
            }
        })
    }
}

#[cfg(test)]
mod tests;
