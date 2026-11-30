//! `!bot config list|get|reload` and SIGHUP: showing the running config and reading the
//! file again. A reload takes the keys that apply live and keeps the ones that need a
//! restart, see `config::keys`.

use std::{path::Path, process::Stdio, sync::Arc, time::Duration};

use tokio::task::JoinError;
use tracing::{info, warn};

use super::Bot;
use crate::{
    chat,
    config::{
        Config, Sound,
        keys::{self, Lookup},
    },
    events::{Trigger, event_in},
    process::TermOnDrop,
    teamspeak::{ReplyTo, TeamspeakRequest},
};

impl Bot {
    /// The running config. A cheap clone, the config itself is shared.
    pub(super) fn config(&self) -> Arc<Config> {
        Arc::clone(&self.config.borrow())
    }

    /// Reads the file again in the background, `reload_done` takes it. Reading it and
    /// running the programs it names takes a moment, the bot goes on meanwhile.
    /// `label` names who asked, for the log, `reply_to` where to answer, `None` for SIGHUP.
    pub(super) fn start_reload(&mut self, label: String, reply_to: Option<ReplyTo>) {
        let location = self.location.clone();
        let old = self.config();
        self.reloads.spawn(async move {
            let read = tokio::task::spawn_blocking(move || -> anyhow::Result<Config> {
                let new = location.load()?;
                crate::check_cookies(&new)?;
                Ok(new)
            });
            let result = match read.await {
                Ok(Ok(new)) => check_programs(&old, &new).await.map(|()| new),
                Ok(Err(err)) => Err(format!("{err:#}")),
                Err(err) => Err(format!("reading the config failed: {err}")),
            };
            Reload {
                label,
                reply_to,
                result,
            }
        });
    }

    /// Takes a config read by `start_reload`, or keeps the running one. The answer says
    /// what changed, in the log and to whoever asked.
    pub(super) fn reload_done(&mut self, joined: Result<Reload, JoinError>) {
        let Reload {
            label,
            reply_to,
            result,
        } = match joined {
            Ok(reload) => reload,
            Err(err) => {
                warn!("a reload of the config panicked: {err}");
                return;
            }
        };
        let answer = result
            .and_then(|new| self.take_config(new))
            .map_err(|reason| {
                format!("the config was not reloaded, the bot keeps the running one: {reason}")
            });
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
            self.outbox.push(TeamspeakRequest::SendMessage {
                to,
                text: chat::escape(&text).into_owned(),
            });
        }
    }

    /// The live keys of `new` become the running config, see `keys::reload`.
    fn take_config(&mut self, new: Config) -> Result<String, String> {
        let reloaded = keys::reload(&self.config(), new).map_err(|err| err.to_string())?;
        if reloaded.live.is_empty() && reloaded.restart.is_empty() {
            return Ok("config reloaded, nothing changed".to_string());
        }
        self.apply_config(reloaded.config);
        let mut text = "config reloaded".to_string();
        if !reloaded.live.is_empty() {
            text += &format!(", applied: {}", reloaded.live.join(", "));
        }
        if !reloaded.restart.is_empty() {
            text += &format!(", after a restart: {}", reloaded.restart.join(", "));
        }
        Ok(text)
    }

    /// Makes `config` the running one: the parts of the bot get it now, the client, the
    /// audio launcher and the log through the channel. Only the sounds of events that
    /// changed are prepared again, the others stay ready. A change of `sources.youtube`
    /// also looks up again the links whose lookup failed, the cause may be fixed now.
    pub(super) fn apply_config(&mut self, config: Config) {
        let old = self.config();
        let config = Arc::new(config);
        self.player.apply_config(&config);
        self.events.apply_config(&config.events);
        self.config.send_replace(Arc::clone(&config));
        let youtube_changed = old.sources.youtube != config.sources.youtube;
        for trigger in Trigger::ALL {
            let sound = &event_in(&config.events, trigger).sound;
            let changed = *sound != event_in(&old.events, trigger).sound;
            let failed_link =
                matches!(sound, Some(Sound::Link(_))) && !self.sounds.contains_key(&trigger);
            if changed || (youtube_changed && failed_link) {
                self.prepare_sound(trigger);
            }
        }
    }

    /// `!bot config get <key>`.
    pub(super) fn config_get(&self, key: &str) -> String {
        match keys::get(&self.config(), key) {
            Ok(Some(value)) => chat::escape(&format!("{key} = {value}")).into_owned(),
            Ok(None) => chat::escape(&format!("{key} is not set")).into_owned(),
            Err(Lookup::Section) => {
                chat::escape(&format!("{key} is a section, see !bot config list {key}"))
                    .into_owned()
            }
            Err(Lookup::Unknown | Lookup::Value) => {
                chat::escape(&format!("there is no key {key}")).into_owned()
            }
        }
    }

    /// `!bot config list [section]`.
    pub(super) fn config_list(&self, section: Option<&str>) -> String {
        let section = section.unwrap_or_default();
        match keys::list(&self.config(), section) {
            Ok(lines) => {
                let lines = lines.iter().map(|line| chat::escape(line).into_owned());
                chat::message(lines, None)
            }
            Err(Lookup::Value) => chat::escape(&format!(
                "{section} is a key, see !bot config get {section}"
            ))
            .into_owned(),
            Err(Lookup::Unknown | Lookup::Section) => {
                chat::escape(&format!("there is no section {section}")).into_owned()
            }
        }
    }
}

/// A config read again in the background, see `start_reload`.
pub(super) struct Reload {
    label: String,
    reply_to: Option<ReplyTo>,
    result: Result<Config, String>,
}

/// How long a program named by a reloaded config gets to answer `--version`.
const PROGRAM_CHECK_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(20)
};

/// What the start checks beyond the file and the cookies, so a reload does not take what
/// would stop the next start: the programs, when their paths changed.
async fn check_programs(old: &Config, new: &Config) -> Result<(), String> {
    let programs = [
        (
            "paths.ffmpeg_path",
            &old.paths.ffmpeg_path,
            &new.paths.ffmpeg_path,
            "-version",
        ),
        (
            "sources.youtube.yt_dlp_path",
            &old.sources.youtube.yt_dlp_path,
            &new.sources.youtube.yt_dlp_path,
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
