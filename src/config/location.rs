//! Where the config file lives and everything that touches it on disk.

use std::{
    fs, io,
    num::NonZeroU8,
    path::{Path, PathBuf},
};

use toml::{Table, Value};

use super::{
    Config, ConfigError, ConfigResult, Sound, Trigger,
    bots::{self, BOTS_DIR, BotNumber},
    edit,
    keys::{self, Change, Scope},
    validate::validate,
};
use crate::secrets::file::{FileError, write_atomic};

/// The mode of a config file the bot writes: the owner and its group read it.
const CONFIG_MODE: u32 = 0o640;
/// The mode of the folder of the files of the bots when the bot creates it.
const BOTS_DIR_MODE: u32 = 0o750;

/// Why `!config set` changed nothing. Shown on the chat to an admin.
#[derive(Debug, thiserror::Error)]
pub enum SetError {
    #[error("there is no key {0}")]
    Unknown(String),
    #[error("{0} is a section, set one of its keys")]
    Section(String),
    #[error("{0} names a file or a program, change it in the config file and use !config reload")]
    FileOnly(String),
    #[error("{key} cannot be set in {path}")]
    Edit {
        key: String,
        path: PathBuf,
        #[source]
        source: Box<edit::EditError>,
    },
    #[error(transparent)]
    Config(#[from] ConfigError),
}

/// The config file without `--config`, where `tsmusic setup` puts it.
pub const DEFAULT_FILE: &str = "/etc/tsmusic/config.toml";

/// Commented template written by `tsmusic setup`. Path is relative to this source file.
pub const TEMPLATE: &str = include_str!("../../config.example.toml");

/// A file changed by `!config set`, for `ConfigLocation::save`.
#[derive(Debug)]
pub struct Edit {
    /// The bot whose file is written, `None` for the config file.
    pub to: Option<BotNumber>,
    /// The new text of that file.
    pub text: String,
}

/// What `!config set` changes, see `ConfigLocation::set`.
#[derive(Debug)]
pub struct Set {
    pub edit: Edit,
    /// The config of the bot with the change.
    pub config: Config,
    pub reach: Reach,
}

/// The bots a set reaches, for the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// The only bot, through the config file.
    Lone,
    /// This bot, through its own file.
    Bot(BotNumber),
    /// Every bot, through the config file, but the bots whose files keep their own value
    /// of the key.
    All { own_values: Vec<BotNumber> },
}

/// The config file and its directory, created from `--config`, and the bot whose file is
/// laid over it.
#[derive(Debug, Clone)]
pub struct ConfigLocation {
    /// The `config.toml` file.
    file_path: PathBuf,
    /// Its directory, the base for relative paths in the config and in the files of bots.
    base_dir: PathBuf,
    /// `None` reads only the config file.
    bot: Option<BotNumber>,
    /// The bots that run, which `fleet.bots` in the file may not say yet before a restart.
    /// `set` counts the larger of the two.
    running: NonZeroU8,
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
            bot: None,
            running: NonZeroU8::MIN,
        })
    }

    /// The same config with the file of `bot` laid over it.
    pub fn for_bot(&self, bot: BotNumber) -> Self {
        Self {
            bot: Some(bot),
            ..self.clone()
        }
    }

    /// The same config, with `running` bots running.
    pub fn with_running(&self, running: NonZeroU8) -> Self {
        Self {
            running,
            ..self.clone()
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// The folder of the files of the bots, next to the config.
    fn bots_dir(&self) -> PathBuf {
        self.base_dir.join(BOTS_DIR)
    }

    /// The file of `bot`, `bots/botN.toml` next to the config.
    pub fn bot_file(&self, bot: BotNumber) -> PathBuf {
        self.bots_dir().join(bot.file_name())
    }

    /// The file of the bot, when it has one.
    pub fn own_file(&self) -> Option<PathBuf> {
        self.bot
            .map(|bot| self.bot_file(bot))
            .filter(|path| path.is_file())
    }

    /// Reads, parses and validates the file, with the file of the bot over it when it has
    /// one. Resolves relative paths.
    pub fn load(&self) -> ConfigResult<Config> {
        let base = read(&self.file_path)?;
        let own = self.read_own()?;
        self.parse_layers(&base, own.as_deref())
    }

    /// `!config set`: the files read again with `key` set to `value` and checked like a
    /// load, the change for `save`. `key` may be one level inside a value, like
    /// `events.on_idle.move_to.channel`. Keys of `Change::FileOnly` are refused. When no
    /// reading of `value` (see `edit::values`) fits, the error is the first that is not a
    /// type mismatch.
    ///
    /// A key of `Scope::Bot` goes to the file of the bot when it has one or the fleet has
    /// more bots, and to the config file with `all`. Every other key goes to the config file.
    /// A key of an event that the file of the bot does not have yet brings along the rest of
    /// its section from the config file, which the section in the file of the bot replaces.
    /// A change of the config file is checked with the file of every bot of the fleet.
    pub fn set(&self, key: &str, value: &str, all: bool) -> Result<Set, SetError> {
        let scope = match keys::find(key) {
            Some((found, _)) if found.change == Change::FileOnly => {
                return Err(SetError::FileOnly(key.to_owned()));
            }
            // `toml_edit` leaves a table inside an inline table out of the file.
            Some((_, name)) if key[name.len()..].matches('.').count() > 1 => {
                return Err(SetError::Unknown(key.to_owned()));
            }
            Some((found, _)) => found.scope,
            None if keys::is_section(key) => return Err(SetError::Section(key.to_owned())),
            None => return Err(SetError::Unknown(key.to_owned())),
        };
        let base = read(&self.file_path)?;
        let own = self.read_own()?;
        // A config file that does not load counts as one bot, the change may mend it.
        let bots = |text: &str| {
            let written = self
                .parse(text)
                .map_or(NonZeroU8::MIN, |config| config.fleet.bots);
            written.max(self.running)
        };
        let to = match self.bot {
            Some(bot) if scope == Scope::Bot && !all => {
                (own.is_some() || bots(&base).get() > 1).then_some(bot)
            }
            _ => None,
        };
        let (path, text) = match to {
            Some(bot) => {
                let own = own.as_deref().unwrap_or_default();
                let text = match self.parse(&base) {
                    Ok(base) => bots::with_event_section(own, &base, key),
                    Err(_) => own.to_owned(),
                };
                (self.bot_file(bot), text)
            }
            None => (self.file_path.clone(), base.clone()),
        };
        let mut errors = Vec::new();
        for candidate in edit::values(value) {
            let edited = edit::set(&text, key, candidate).map_err(|source| SetError::Edit {
                key: key.to_owned(),
                path: path.clone(),
                source: Box::new(source),
            })?;
            let checked = match to {
                Some(bot) => self
                    .parse_layers(&base, Some(&edited))
                    .map(|config| (config, Reach::Bot(bot))),
                None => self
                    .parse_layers(&edited, own.as_deref())
                    .and_then(|config| {
                        let fleet = bots(&edited);
                        let own_values = self.check_fleet(&edited, fleet, key, scope)?;
                        let reach = if all || fleet.get() > 1 {
                            Reach::All { own_values }
                        } else {
                            Reach::Lone
                        };
                        Ok((config, reach))
                    }),
            };
            match checked {
                Ok((config, reach)) => {
                    return Ok(Set {
                        edit: Edit { to, text: edited },
                        config,
                        reach,
                    });
                }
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

    /// Checks `base`, a changed text of the config file, with the file of every other bot of
    /// the `fleet` bots, so the change does not stop one of them. Gives the bots whose files
    /// keep their own value of `key`, a key of `scope`.
    fn check_fleet(
        &self,
        base: &str,
        fleet: NonZeroU8,
        key: &str,
        scope: Scope,
    ) -> ConfigResult<Vec<BotNumber>> {
        let mut own_values = Vec::new();
        for bot in BotNumber::all(fleet) {
            let location = self.for_bot(bot);
            let Some(own) = location.read_own()? else {
                continue;
            };
            if Some(bot) != self.bot {
                location.parse_layers(base, Some(&own))?;
            }
            if scope == Scope::Bot
                && own
                    .parse::<Table>()
                    .is_ok_and(|own| bots::has_own_value(&own, key))
            {
                own_values.push(bot);
            }
        }
        Ok(own_values)
    }

    /// Writes the file changed by `set` atomically with mode `0640`, and the folder of the
    /// files of the bots when it is missing. A file that is a symlink stays one, the file
    /// it points to is written.
    pub fn save(&self, edit: &Edit) -> Result<(), FileError> {
        let path = match edit.to {
            Some(bot) => {
                let dir = self.bots_dir();
                create_dir(&dir).map_err(|source| FileError::CreateDir {
                    path: dir.clone(),
                    source,
                })?;
                dir.join(bot.file_name())
            }
            None => self.file_path.clone(),
        };
        // A missing or dangling file is written where it is named. Any other error would
        // put a plain file in place of a symlink, so it is returned.
        let target = match fs::canonicalize(&path) {
            Ok(target) => target,
            Err(err) if err.kind() == io::ErrorKind::NotFound => path,
            Err(source) => return Err(FileError::Write { path, source }),
        };
        write_atomic(&target, &edit.text, CONFIG_MODE)
    }

    /// The text of the file of the bot, `None` without a bot or without its file.
    fn read_own(&self) -> ConfigResult<Option<String>> {
        let Some(bot) = self.bot else {
            return Ok(None);
        };
        match read(&self.bot_file(bot)) {
            Ok(text) => Ok(Some(text)),
            Err(ConfigError::NotFound { .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// `base`, the text of the config file, with `own`, the text of the file of the bot,
    /// over it. Checked like `parse`, first `base` alone, so an error names the file that
    /// has it.
    ///
    /// A bot after the first without a nickname of its own gets the one of the config file
    /// with its number, see `bots::numbered`.
    fn parse_layers(&self, base: &str, own: Option<&str>) -> ConfigResult<Config> {
        let shared = self.parse(base)?;
        let Some(bot) = self.bot else {
            return Ok(shared);
        };
        let (mut config, own_nickname) = match own {
            Some(own) => {
                let (mut config, own_nickname) = self.parse_own(base, bot, own)?;
                config.permissions.fleet_admin_groups = shared.permissions.admin_groups;
                (config, own_nickname)
            }
            None => (shared, false),
        };
        if bot != BotNumber::FIRST && !own_nickname {
            config.teamspeak.nickname = bots::numbered(&config.teamspeak.nickname, bot);
        }
        Ok(config)
    }

    /// `base` with `own`, the text of the file of `bot`, over it, and whether `own` has a
    /// nickname. `base` is already checked.
    fn parse_own(&self, base: &str, bot: BotNumber, own: &str) -> ConfigResult<(Config, bool)> {
        let path = self.bot_file(bot);
        let parse_error = |source| ConfigError::Parse {
            path: path.clone(),
            source,
        };
        // Alone first, so a wrong value gets its line in the file of the bot.
        toml::from_str::<Config>(own).map_err(parse_error)?;
        let own: Table = toml::from_str(own).map_err(parse_error)?;
        if let Some(key) = bots::shared_key(&own) {
            return Err(ConfigError::Shared { path, key });
        }
        let own_nickname = bots::has_own_value(&own, "teamspeak.nickname");
        let mut tree: Table = toml::from_str(base).expect("base is parsed above");
        bots::merge(&mut tree, own);
        let mut config: Config = Value::Table(tree).try_into().map_err(parse_error)?;
        validate(&config).map_err(|source| ConfigError::InvalidTogether {
            path,
            base: self.file_path.clone(),
            source,
        })?;
        self.resolve_paths(&mut config);
        Ok((config, own_nickname))
    }

    /// Parses and validates `content`, the config file alone, resolves relative paths.
    pub fn parse(&self, content: &str) -> ConfigResult<Config> {
        let mut config: Config = toml::from_str(content).map_err(|source| ConfigError::Parse {
            path: self.file_path.clone(),
            source,
        })?;

        validate(&config).map_err(|source| ConfigError::Invalid {
            path: self.file_path.clone(),
            source,
        })?;

        self.resolve_paths(&mut config);
        config.permissions.fleet_admin_groups = config.permissions.admin_groups.clone();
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

/// Reads a config file or the file of a bot.
fn read(path: &Path) -> ConfigResult<String> {
    fs::read_to_string(path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => ConfigError::NotFound {
            path: path.to_path_buf(),
        },
        io::ErrorKind::PermissionDenied => ConfigError::NoAccess {
            path: path.to_path_buf(),
        },
        _ => ConfigError::Read {
            path: path.to_path_buf(),
            source,
        },
    })
}

/// Creates `dir` with `BOTS_DIR_MODE` when it is missing.
fn create_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match fs::DirBuilder::new().mode(BOTS_DIR_MODE).create(dir) {
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

/// A value of another type than the key takes, like a number for a name.
fn is_type_mismatch(err: &ConfigError) -> bool {
    matches!(err, ConfigError::Parse { source, .. } if source.message().starts_with("invalid type"))
}
