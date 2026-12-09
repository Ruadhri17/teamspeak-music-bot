//! Where the config file lives and everything that touches it on disk.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use super::{
    Config, ConfigError, ConfigResult, Sound, Trigger, edit,
    keys::{self, Change},
    validate::validate,
};
use crate::secrets::file::{FileError, write_atomic};

/// The mode of a config file the bot writes: the owner and its group read it.
const CONFIG_MODE: u32 = 0o640;

/// Why `!config set` changed nothing. Shown on the chat to an admin.
#[derive(Debug, thiserror::Error)]
pub enum SetError {
    #[error("there is no key {0}")]
    Unknown(String),
    #[error("{0} is a section, set one of its keys")]
    Section(String),
    #[error("{0} names a file or a program, change it in the config file and use !config reload")]
    FileOnly(String),
    #[error("{key} cannot be set")]
    Edit {
        key: String,
        #[source]
        source: edit::EditError,
    },
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// The config file without `--config`, where `tsmusic setup` puts it.
pub const DEFAULT_FILE: &str = "/etc/tsmusic/config.toml";

/// Commented template written by `tsmusic init`. Path is relative to this source file.
pub const TEMPLATE: &str = include_str!("../../config.example.toml");

/// The config file and its directory, created from `--config`.
#[derive(Debug, Clone)]
pub struct ConfigLocation {
    /// The `config.toml` file.
    file_path: PathBuf,
    /// Its directory, the base for relative paths in the config.
    base_dir: PathBuf,
}

impl ConfigLocation {
    /// Makes `file_path` absolute. The file does not need to exist yet.
    pub fn new(file_path: PathBuf) -> ConfigResult<Self> {
        let invalid = |source| ConfigError::InvalidPath {
            path: file_path.clone(),
            source,
        };

        let file_path = std::path::absolute(&file_path).map_err(invalid)?;
        let base_dir = file_path
            .parent()
            .ok_or_else(|| {
                invalid(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not a file path",
                ))
            })?
            .to_path_buf();

        Ok(Self {
            file_path,
            base_dir,
        })
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Writes `TEMPLATE` to the file. Refuses to overwrite an existing file unless `force`.
    pub fn init(&self, force: bool) -> ConfigResult<()> {
        let result = if force {
            fs::write(&self.file_path, TEMPLATE)
        } else {
            // `create_new` fails with `AlreadyExists` if the file is there.
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&self.file_path)
                .and_then(|mut file| file.write_all(TEMPLATE.as_bytes()))
        };

        result.map_err(|source| match source.kind() {
            io::ErrorKind::AlreadyExists => ConfigError::AlreadyExists {
                path: self.file_path.clone(),
            },
            _ => ConfigError::Write {
                path: self.file_path.clone(),
                source,
            },
        })
    }

    /// Reads, parses and validates the file. Resolves relative paths.
    pub fn load(&self) -> ConfigResult<Config> {
        self.parse(&self.read()?)
    }

    /// `!config set`: the file read again with `key` set to `value` and checked like a
    /// load, the new text for `save` and its config. `key` may be one level inside a value,
    /// like `events.on_idle.move_to.channel`. Keys of `Change::FileOnly` are refused. When
    /// no reading of `value` (see `edit::values`) fits, the error is the first that is not
    /// a type mismatch.
    pub fn set(&self, key: &str, value: &str) -> Result<(String, Config), SetError> {
        match keys::find(key) {
            Some((found, _)) if found.change == Change::FileOnly => {
                return Err(SetError::FileOnly(key.to_owned()));
            }
            // `toml_edit` leaves a table inside an inline table out of the file.
            Some((_, name)) if key[name.len()..].matches('.').count() > 1 => {
                return Err(SetError::Unknown(key.to_owned()));
            }
            Some(_) => {}
            None if keys::is_section(key) => return Err(SetError::Section(key.to_owned())),
            None => return Err(SetError::Unknown(key.to_owned())),
        }
        let text = self.read()?;
        let mut errors = Vec::new();
        for candidate in edit::values(value) {
            let edited = edit::set(&text, key, candidate).map_err(|source| SetError::Edit {
                key: key.to_owned(),
                source,
            })?;
            match self.parse(&edited) {
                Ok(config) => return Ok((edited, config)),
                Err(err) => errors.push(err),
            }
        }
        let shown = errors
            .iter()
            .position(|err| !is_type_mismatch(err))
            .unwrap_or(0);
        Err(errors
            .into_iter()
            .nth(shown)
            .expect("values gives at least the text")
            .into())
    }

    /// Writes `text`, from `set`, over the file atomically with mode `0640`. A config that
    /// is a symlink stays one, the file it points to is written.
    pub fn save(&self, text: &str) -> Result<(), FileError> {
        // A missing or dangling file is written where it is named. Any other error would
        // put a plain file in place of a symlink, so it is returned.
        let target = match fs::canonicalize(&self.file_path) {
            Ok(target) => target,
            Err(err) if err.kind() == io::ErrorKind::NotFound => self.file_path.clone(),
            Err(source) => {
                return Err(FileError::Write {
                    path: self.file_path.clone(),
                    source,
                });
            }
        };
        write_atomic(&target, text, CONFIG_MODE)
    }

    fn read(&self) -> ConfigResult<String> {
        fs::read_to_string(&self.file_path).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => ConfigError::NotFound {
                path: self.file_path.clone(),
            },
            io::ErrorKind::PermissionDenied => ConfigError::NoAccess {
                path: self.file_path.clone(),
            },
            _ => ConfigError::Read {
                path: self.file_path.clone(),
                source,
            },
        })
    }

    /// Parses and validates `content`, resolves relative paths.
    fn parse(&self, content: &str) -> ConfigResult<Config> {
        let mut config: Config = toml::from_str(content).map_err(|source| ConfigError::Parse {
            path: self.file_path.clone(),
            source,
        })?;

        validate(&config).map_err(|source| ConfigError::Invalid {
            path: self.file_path.clone(),
            source,
        })?;

        self.resolve_paths(&mut config);
        Ok(config)
    }

    /// Makes relative paths (`state_dir`, `secrets_file`, event sound files, `music_dir`,
    /// `cookies_file`) relative to `base_dir`. Links in event sounds stay as they are.
    /// Bare program names (`ffmpeg`, `yt-dlp`) stay as they are and are looked up in `PATH`.
    /// `teamspeak.identity_file` is relative to `state_dir` and is joined where it is used.
    fn resolve_paths(&self, config: &mut Config) {
        self.resolve(&mut config.paths.state_dir);
        self.resolve(&mut config.paths.secrets_file);

        for trigger in Trigger::ALL {
            if let Some(Sound::File(path)) = &mut config.events.event_mut(trigger).sound {
                self.resolve(path);
            }
        }
        let optional = [
            config.sources.local.music_dir.as_mut(),
            config.sources.youtube.cookies_file.as_mut(),
        ];
        for path in optional.into_iter().flatten() {
            self.resolve(path);
        }

        self.resolve_program(&mut config.paths.ffmpeg_path);
        self.resolve_program(&mut config.paths.yt_dlp_path);
    }

    /// Joins relative path with `base_dir`. Absolute path stays as it is.
    fn resolve(&self, path: &mut PathBuf) {
        *path = self.base_dir.join(&*path);
    }

    /// Like `resolve`, but a bare name (`ffmpeg`) is left alone so it is looked up in `PATH`.
    fn resolve_program(&self, path: &mut PathBuf) {
        let has_dir = path.parent().is_some_and(|dir| !dir.as_os_str().is_empty());
        if has_dir {
            self.resolve(path);
        }
    }
}

/// A value of another type than the key takes, like a number for a name.
fn is_type_mismatch(err: &ConfigError) -> bool {
    matches!(err, ConfigError::Parse { source, .. } if source.message().starts_with("invalid type"))
}
