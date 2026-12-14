//! `!config list|get|set|reload` and SIGHUP: showing the running config, changing one
//! key of the file and reading the file again. A reload takes the keys that apply live and
//! keeps the ones that need a restart, see `config::keys`.

use std::{path::Path, process::Stdio, sync::Arc, time::Duration};

use tokio::{
    sync::{
        OwnedMutexGuard,
        broadcast::error::{RecvError, TryRecvError},
    },
    task::JoinError,
};
use tracing::{Instrument, info, warn};

use super::Bot;
use crate::{
    chat,
    config::{
        BotNumber, Config, ConfigLocation, Edit, Reach, Set, Sound,
        keys::{self, Lookup},
    },
    events::Trigger,
    process::TermOnDrop,
    sources,
    teamspeak::{Avatar, ReplyTo, TeamspeakRequest, load_image},
};

impl Bot {
    /// The running config. A cheap clone, the config itself is shared.
    pub(super) fn config(&self) -> Arc<Config> {
        Arc::clone(&self.config.borrow())
    }

    /// Whether a reload or a set is still being read and checked. No other one starts
    /// meanwhile: the chat is refused, SIGHUP and the changes of other bots wait. Two at
    /// once could each undo the other.
    pub(super) fn config_busy(&self) -> bool {
        !self.reloads.is_empty()
    }

    /// Reads the file again in the background, `reload_done` takes it. Reading it and
    /// running the programs it names takes a moment, the bot goes on meanwhile.
    /// `label` names who asked, for the log, `reply_to` where to answer, `None` for SIGHUP.
    pub(super) fn start_reload(&mut self, label: String, reply_to: Option<ReplyTo>) {
        self.start_read(label, reply_to, None);
    }

    /// `!config set`: the file with `key` set to `value`, checked like a reload and
    /// saved, then taken by `reload_done`. Other changes of the files come with it, as with
    /// a reload. When the file cannot be saved, the change still runs until a restart or the
    /// next reload or set reads the files. `all` see `ConfigLocation::set`. Gives the answer
    /// at once when a set of another bot is writing the files, see `FleetLink::writes`.
    pub(super) fn start_set(
        &mut self,
        label: String,
        reply_to: ReplyTo,
        key: String,
        value: String,
        all: bool,
    ) -> Option<String> {
        // Held until the file is saved, a set of another bot waits for none of it.
        let Ok(writing) = Arc::clone(&self.writes).try_lock_owned() else {
            return Some(CONFIG_BUSY.to_string());
        };
        let request = SetRequest { key, value, all };
        self.start_read(label, Some(reply_to), Some((request, writing)));
        None
    }

    fn start_read(
        &mut self,
        label: String,
        reply_to: Option<ReplyTo>,
        set: Option<(SetRequest, OwnedMutexGuard<()>)>,
    ) {
        let location = self.location.clone();
        let old = self.config();
        let (set, writing) = set.unzip();
        let key = set.as_ref().map(|set| set.key.clone());
        let read = async move {
            // Moved in, so the lock of a set is held until the file is saved.
            let _writing = writing;
            let read_from = location.clone();
            let read = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                let (edit, new) = match set {
                    Some(SetRequest { key, value, all }) => {
                        let Set {
                            edit,
                            config,
                            reach,
                        } = read_from.set(&key, &value, all)?;
                        (Some((edit, reach)), config)
                    }
                    None => (None, read_from.load()?),
                };
                crate::deps::check_cookies(&new)?;
                crate::deps::check_avatar(&new)?;
                Ok((edit, new))
            });
            let (result, reach, unsaved) = match read.await {
                Ok(Ok((edit, new))) => match check_new(&old, &new).await {
                    Ok(avatar) => match edit {
                        Some((edit, reach)) => {
                            let unsaved = save(location, edit).await;
                            (Ok((new, avatar)), Some(reach), unsaved)
                        }
                        None => (Ok((new, avatar)), None, None),
                    },
                    Err(reason) => (Err(reason), None, None),
                },
                Ok(Err(err)) => (Err(format!("{err:#}")), None, None),
                Err(err) => (Err(format!("reading the config failed: {err}")), None, None),
            };
            Reload {
                label,
                reply_to,
                key,
                result,
                reach,
                unsaved,
            }
        };
        self.reloads.spawn(read.in_current_span());
    }

    /// Takes a config read by `start_read`, or keeps the running one. The answer says
    /// what changed, in the log and to whoever asked.
    pub(super) fn reload_done(&mut self, joined: Result<Reload, JoinError>) {
        let Reload {
            label,
            reply_to,
            key,
            result,
            reach,
            unsaved,
        } = match joined {
            Ok(reload) => reload,
            Err(err) => {
                warn!("a reload of the config panicked: {err}");
                return;
            }
        };
        // The other bots read the config file as well after it changed or the admin asked
        // for it. Not after SIGHUP, which reaches every bot, nor after a reload that the
        // change of another bot started, which would send it back.
        let others_read = reply_to.is_some()
            && match &reach {
                None => key.is_none(),
                Some(Reach::Bot(_)) => false,
                Some(Reach::Lone | Reach::All { .. }) => unsaved.is_none(),
            };
        // A set the file did not keep reaches only this bot, the others never read it.
        let reach = match reach {
            Some(Reach::All { .. }) if unsaved.is_some() => Some(Reach::Bot(self.number)),
            reach => reach,
        };
        let had_avatar = self.config().teamspeak.avatar.is_some();
        let (result, avatar) = match result {
            Ok((new, avatar)) => (Ok(new), avatar),
            Err(reason) => (Err(reason), None),
        };
        let answer = result
            .and_then(|new| self.take_config(new))
            .map(|changes| changes.describe(key.as_deref(), reach.as_ref(), unsaved.as_deref()))
            .map_err(|reason| match &key {
                Some(key) => format!("{key} was not set: {reason}"),
                None => {
                    format!("the config was not reloaded, the bot keeps the running one: {reason}")
                }
            });
        // The image may have changed under the same name, which the config does not show.
        if answer.is_ok() && (had_avatar || avatar.is_some()) {
            self.outbox
                .push(TeamspeakRequest::SetAvatar(avatar.map(Arc::new)));
        }
        let text = match answer {
            Ok(text) => {
                info!("{label}: {text}");
                text
            }
            Err(text) => {
                warn!("{label}: {text}");
                text
            }
        };
        if let Some(to) = reply_to {
            self.say(to, chat::escape(&text).into_owned());
        }
        if others_read {
            // `Err` only without receivers, and this bot keeps one.
            let _ = self.changes.send(self.number);
        }
    }

    /// Bots changed or read again the config file: this one reads it too, once for all the
    /// changes waiting, the answer goes to the log.
    pub(super) fn fleet_changed(&mut self, mut changed: Result<BotNumber, RecvError>) {
        let mut from: Vec<BotNumber> = Vec::new();
        let mut missed = false;
        loop {
            match changed {
                Ok(number) if number == self.number || from.contains(&number) => {}
                Ok(number) => from.push(number),
                Err(RecvError::Lagged(_)) => missed = true,
                // Never, this bot keeps a sender.
                Err(RecvError::Closed) => {}
            }
            changed = match self.changed.try_recv() {
                Ok(number) => Ok(number),
                Err(TryRecvError::Lagged(skipped)) => Err(RecvError::Lagged(skipped)),
                Err(TryRecvError::Empty | TryRecvError::Closed) => break,
            };
        }
        let by = if missed {
            "other bots".to_owned()
        } else {
            let names: Vec<String> = from.iter().map(ToString::to_string).collect();
            names.join(", ")
        };
        if missed || !from.is_empty() {
            self.start_reload(format!("config read again by {by}"), None);
        }
    }

    /// The live keys of `new` become the running config, see `keys::reload`.
    fn take_config(&mut self, new: Config) -> Result<Changes, String> {
        let keys::Reload {
            config,
            live,
            restart,
            unused,
        } = keys::reload(&self.config(), new).map_err(|err| err.to_string())?;
        let changes = Changes {
            live,
            restart,
            unused,
        };
        if !changes.is_empty() {
            self.apply_config(config);
        }
        Ok(changes)
    }

    /// Makes `config` the running one: the parts of the bot get it now, the client, the
    /// audio launcher and the log through the channel. Only the sounds of events that
    /// changed are prepared again, the others stay ready. Without `avatar` in
    /// `on_song_start` the picture of the song gives way to `teamspeak.avatar`. A change of
    /// what a link's lookup runs with looks up again the link if it is not found yet: a
    /// failed lookup may work now, one in progress runs with the old settings.
    pub(super) fn apply_config(&mut self, config: Config) {
        let old = self.config();
        let config = Arc::new(config);
        self.player.apply_config(&config);
        self.events.apply_config(&config.events);
        if config.events.on_song_start.avatar.is_none() {
            self.hide_picture();
        }
        self.config.send_replace(Arc::clone(&config));
        for trigger in Trigger::ALL {
            let sound = &config.events.event(trigger).sound;
            let changed = *sound != old.events.event(trigger).sound;
            let lookup_changed = match sound {
                Some(Sound::Link(url)) => sources::lookup_changed(&old, &config, url),
                Some(Sound::File(_)) | None => false,
            };
            let not_found = !self.sounds.contains_key(&trigger);
            if changed || (lookup_changed && not_found) {
                self.prepare_sound(trigger);
            }
        }
    }

    /// `!config get <key>`.
    pub(super) fn config_get(&self, key: &str) -> String {
        let text = match keys::get(&self.config(), key) {
            Ok(Some(value)) => format!("{key} = {value}"),
            Ok(None) => format!("{key} is not set"),
            Err(Lookup::Section) => format!("{key} is a section, see !config list {key}"),
            Err(Lookup::Unknown | Lookup::Value) => format!("there is no key {key}"),
        };
        chat::escape(&text).into_owned()
    }

    /// `!config list [section]`.
    pub(super) fn config_list(&self, section: Option<&str>) -> String {
        let section = section.unwrap_or_default();
        let text = match keys::list(&self.config(), section) {
            Ok(lines) => return chat::message(lines.iter().map(|line| chat::escape(line)), None),
            Err(Lookup::Value) => format!("{section} is a key, see !config get {section}"),
            Err(Lookup::Unknown | Lookup::Section) => format!("there is no section {section}"),
        };
        chat::escape(&text).into_owned()
    }
}

/// A config read again in the background, see `start_read`.
pub(super) struct Reload {
    label: String,
    reply_to: Option<ReplyTo>,
    /// The key of `!config set`, `None` for a reload.
    key: Option<String>,
    /// The config read, with the avatar made of its `teamspeak.avatar`.
    result: Result<(Config, Option<Avatar>), String>,
    /// The bots a set reaches.
    reach: Option<Reach>,
    /// Why the file of a set was not saved.
    unsaved: Option<String>,
}

/// The answer to `!config` while the files are read or written.
pub(super) const CONFIG_BUSY: &str = "the config file is being read, try again in a moment";

/// `!config set [--all] <key> <value>`, see `ConfigLocation::set`.
struct SetRequest {
    key: String,
    value: String,
    all: bool,
}

/// The keys a reload or a set changed, sorted.
struct Changes {
    live: Vec<String>,
    restart: Vec<String>,
    unused: Vec<String>,
}

impl Changes {
    fn is_empty(&self) -> bool {
        self.live.is_empty() && self.restart.is_empty() && self.unused.is_empty()
    }

    /// The answer: what a reload, or a set of `key`, changed. Keys that need a restart are
    /// not applied at all when the file was not saved, see `unsaved`.
    fn describe(&self, key: Option<&str>, reach: Option<&Reach>, unsaved: Option<&str>) -> String {
        let mut parts = vec![match (key, reach) {
            (Some(key), Some(Reach::All { .. })) => format!("{key} set for all bots"),
            (Some(key), Some(Reach::Bot(bot))) => format!("{key} set for {bot}"),
            (Some(key), Some(Reach::Lone) | None) => format!("{key} set"),
            (None, _) => "config reloaded".to_string(),
        }];
        match reach {
            Some(Reach::All { own_values }) => match own_values.as_slice() {
                [] => {}
                [bot] => parts.push(format!("{bot} keeps its own value")),
                bots => {
                    let names: Vec<String> = bots.iter().map(ToString::to_string).collect();
                    parts.push(format!("{} keep their own value", names.join(", ")));
                }
            },
            Some(Reach::Lone | Reach::Bot(_)) | None => {}
        }
        if self.is_empty() {
            parts.push("nothing changed".to_string());
        }
        if !self.live.is_empty() {
            parts.push(format!("applied: {}", self.live.join(", ")));
        }
        if !self.restart.is_empty() {
            let when = if unsaved.is_some() {
                "not applied"
            } else {
                "after a restart"
            };
            parts.push(format!("{when}: {}", self.restart.join(", ")));
        }
        if !self.unused.is_empty() {
            parts.push(format!("not used yet: {}", self.unused.join(", ")));
        }
        if let Some(reason) = unsaved {
            parts.push(format!(
                "the file was not saved, a restart or a reload undoes it: {reason}"
            ));
        }
        parts.join(", ")
    }
}

/// Writes the file of a set. Gives why it was not saved.
async fn save(location: ConfigLocation, edit: Edit) -> Option<String> {
    match tokio::task::spawn_blocking(move || location.save(&edit)).await {
        Ok(Ok(())) => None,
        Ok(Err(err)) => Some(format!("{:#}", anyhow::Error::from(err))),
        Err(err) => Some(format!("saving the config failed: {err}")),
    }
}

/// How long a program named by a reloaded config gets to answer `--version`.
const PROGRAM_CHECK_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(20)
};

/// What the start checks beyond the file and the cookies, so a reload does not take what
/// would stop the next start: the programs, when their paths changed.
/// Checks what `new` names: the programs that changed and the image of the avatar, which
/// ffmpeg must be able to read. Returns the avatar made of it, for the client.
async fn check_new(old: &Config, new: &Config) -> Result<Option<Avatar>, String> {
    check_programs(old, new).await?;
    let Some(path) = &new.teamspeak.avatar else {
        return Ok(None);
    };
    load_image(&new.paths.ffmpeg_path, path)
        .await
        .map(Some)
        .map_err(|err| format!("teamspeak.avatar: {err:#}"))
}

async fn check_programs(old: &Config, new: &Config) -> Result<(), String> {
    let programs = [
        (
            "paths.ffmpeg_path",
            &old.paths.ffmpeg_path,
            &new.paths.ffmpeg_path,
            "-version",
        ),
        (
            "paths.yt_dlp_path",
            &old.paths.yt_dlp_path,
            &new.paths.yt_dlp_path,
            "--version",
        ),
    ];
    for (key, was, now, flag) in programs {
        if was != now {
            starts(now, flag)
                .await
                .map_err(|reason| format!("{key}: {reason}"))?;
        }
    }
    Ok(())
}

/// `path` with `flag` exits successfully within `PROGRAM_CHECK_TIMEOUT`. A program that
/// hangs is stopped.
async fn starts(path: &Path, flag: &str) -> Result<(), String> {
    let mut command = tokio::process::Command::new(path);
    command
        .arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command
        .spawn()
        .map_err(|err| format!("{} does not start: {err}", path.display()))?;
    let mut child = TermOnDrop::new(child);
    match tokio::time::timeout(PROGRAM_CHECK_TIMEOUT, child.output()).await {
        Ok(Ok(output)) if output.status.success() => Ok(()),
        Ok(Ok(output)) => Err(format!("{} exited with {}", path.display(), output.status)),
        Ok(Err(err)) => Err(format!("{} failed: {err}", path.display())),
        Err(_) => Err(format!(
            "{} did not answer in {:?}",
            path.display(),
            PROGRAM_CHECK_TIMEOUT
        )),
    }
}
