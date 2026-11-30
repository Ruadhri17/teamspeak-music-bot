//! `!bot config list|get|reload` and SIGHUP: showing the running config and reading the
//! file again. A reload takes the keys that apply live and keeps the ones that need a
//! restart, see `config::keys`.

use std::sync::Arc;

use super::Bot;
use crate::{
    chat,
    config::{
        Config, Sound,
        keys::{self, Lookup},
    },
    events::{Trigger, event_in},
};

impl Bot {
    /// The running config. A cheap clone, the config itself is shared.
    pub(super) fn config(&self) -> Arc<Config> {
        Arc::clone(&self.config.borrow())
    }

    /// Reads the file again. The answer says what changed, a broken file changes nothing
    /// and gives `Err` with the reason.
    pub(super) fn reload(&mut self) -> Result<String, String> {
        let not_reloaded = |reason: String| {
            format!("the config was not reloaded, the bot keeps the running one: {reason}")
        };
        let new = self
            .location
            .load()
            .map_err(|err| not_reloaded(format!("{:#}", anyhow::Error::from(err))))?;
        check(&self.config(), &new).map_err(|err| not_reloaded(format!("{err:#}")))?;
        let reloaded =
            keys::reload(&self.config(), new).map_err(|err| not_reloaded(err.to_string()))?;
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

/// What the start checks beyond the file itself, so a reload does not take what would
/// stop the next start: the cookie file, and the programs when their paths changed.
/// Running the programs takes a moment, so only then.
fn check(old: &Config, new: &Config) -> anyhow::Result<()> {
    crate::check_cookies(new)?;
    let programs_changed = old.paths.ffmpeg_path != new.paths.ffmpeg_path
        || old.sources.youtube.yt_dlp_path != new.sources.youtube.yt_dlp_path;
    if programs_changed {
        crate::check_dependencies(new)?;
    }
    Ok(())
}
