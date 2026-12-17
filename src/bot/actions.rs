//! Running the actions of events: the volume, the message, the avatar, the sound, and after
//! the sound the move, description and nickname, with their placeholders filled in. Also the
//! bot's own rules: clearing the queue at home.
//!
//! The rest of an event waits for its sound in `Bot::waiting`. The player reports how the
//! sound ended:
//! - played to its end: the rest runs
//! - played to its end after a welcome or `on_connect`: the waiting tracks start
//! - stopped by music (`!play`, `!resume`, `!queue jump`, `!next` with songs waiting): the
//!   goodbye is over, the bot stays
//! - stopped by a command with nothing to play after it (`!next`, `!queue clear`):
//!   the sound is skipped, the rest runs, so the bot still leaves
//! - the bot moved, or another event's sound: the rest is dropped

use std::{borrow::Cow, num::NonZeroUsize, path::Path, sync::Arc};

use tokio::{
    sync::Semaphore,
    task::{AbortHandle, Id, JoinError},
    time::Instant,
};
use tracing::{Instrument, debug, info, warn};
use url::Url;

use super::Bot;
use crate::{
    chat,
    config::{Config, EventAvatar, EventVolume, Sound, SourceKind},
    events::{Action, Trigger},
    sources::{self, Location, QueryType, SearchKind, TrackRef, twitch},
    teamspeak::{ReplyTo, TeamspeakRequest},
    template::{Placeholder, Template},
};

/// TeamSpeak refuses longer nicknames. A nickname with placeholders is cut to this.
const MAX_NICKNAME_CHARS: usize = 30;

/// A finished lookup of a sound given as a link.
pub(super) type SoundLookup = (Trigger, Result<TrackRef, String>);

impl Bot {
    /// Files are ready at once, links are looked up in the background, once. An event that
    /// fires before its lookup is done runs without the sound.
    pub(super) fn prepare_sounds(&mut self) {
        for trigger in Trigger::ALL {
            self.prepare_sound(trigger);
        }
    }

    /// The sound of one event, as the running config has it. A lookup of an earlier sound
    /// of the event is stopped, with its `yt-dlp`.
    pub(super) fn prepare_sound(&mut self, trigger: Trigger) {
        if let Some(earlier) = self.sound_tasks.remove(&trigger) {
            earlier.abort();
        }
        self.sounds.remove(&trigger);
        match self.events.event(trigger).sound.clone() {
            None => {}
            Some(Sound::File(path)) => {
                let track = TrackRef {
                    title: file_title(&path),
                    location: Location::File(path),
                    artist: None,
                    duration: None,
                    picture: None,
                };
                self.sounds.insert(trigger, track);
            }
            Some(Sound::Link(url)) => {
                let config = self.config();
                let slots = Arc::clone(&self.lookup_slots);
                let task = self.sound_lookups.spawn(
                    async move { (trigger, find_sound(&config, &slots, url).await) }
                        .in_current_span(),
                );
                self.sound_tasks.insert(trigger, task);
            }
        }
    }

    /// Only the lookup of the event's current sound counts: a stopped one that had ended
    /// already still gives its result here.
    pub(super) fn sound_found(&mut self, joined: Result<(Id, SoundLookup), JoinError>) {
        match joined {
            Ok((id, (trigger, result))) => {
                if self.sound_tasks.get(&trigger).map(AbortHandle::id) != Some(id) {
                    debug!(
                        "an earlier {} sound was found, it is not used any more",
                        trigger.name()
                    );
                    return;
                }
                self.sound_tasks.remove(&trigger);
                match result {
                    Ok(track) => {
                        info!("{} sound: {}", trigger.name(), track.title);
                        self.sounds.insert(trigger, track);
                    }
                    Err(err) => warn!(
                        "the {} sound could not be found, the event runs without it: {err}",
                        trigger.name()
                    ),
                }
            }
            // Stopped by `prepare_sound`, a newer lookup took its place.
            Err(err) if err.is_cancelled() => {}
            Err(err) => warn!("the lookup of an event sound panicked: {err}"),
        }
    }

    pub(super) fn run_actions(&mut self, actions: Vec<Action>) {
        for action in actions {
            debug!("event action: {action:?}");
            match action {
                Action::Run(trigger) => self.run_event(trigger),
                // Nobody listens at home, the music stops.
                Action::StopAtHome => self.queue_clear(),
                Action::Moved { home } => {
                    // The actions of an event belong to the channel it fired in.
                    self.waiting = None;
                    self.held_goodbye = None;
                    self.player.stop_sound();
                    self.report();
                    // Home always means a fresh start, whoever moved the bot.
                    if home {
                        self.queue_clear();
                    }
                }
            }
        }
    }

    /// The volume, the message and the avatar at once, then the sound, the rest after the
    /// sound.
    fn run_event(&mut self, trigger: Trigger) {
        // A later song or a stop came first, there is nothing to fill `{song}` with.
        if trigger == Trigger::SongStart && self.player.current().is_none() {
            debug!("{} skipped, the song is no longer playing", trigger.name());
            return;
        }
        // The bot is on its way out, with a sound or without: songs that waited for a
        // welcome no longer start when it ends.
        if trigger.is_leaving() {
            self.queue_waits_for_welcome = false;
        }
        if let Some(volume) = self.events.event(trigger).set_volume {
            let volume = match volume {
                EventVolume::Default => self.config().audio.default_volume,
                EventVolume::Set(volume) => volume,
            };
            // Validation keeps it within `audio.max_volume`, the only reason to refuse it.
            if let Err(err) = self.player.set_volume(volume) {
                warn!("the {} volume was not set: {err}", trigger.name());
            }
        }
        if let Some(message) = &self.events.event(trigger).message {
            let text = self.fill(trigger, message, "", true);
            self.say(ReplyTo::Channel, text);
        }
        // Validation allows it only in `on_song_start`, whose song plays.
        if self.events.event(trigger).avatar == Some(EventAvatar::Song) {
            self.show_picture();
        }
        if self.events.event(trigger).sound.is_some() && self.play_event_sound(trigger) {
            self.waiting = Some(trigger);
        } else {
            self.rest_or_hold(trigger);
        }
    }

    /// `true` when the sound started, its end runs the rest.
    fn play_event_sound(&mut self, trigger: Trigger) -> bool {
        let Some(sound) = self.sounds.get(&trigger) else {
            warn!(
                "the {} sound is not ready (its link is still looked up or failed), skipped",
                trigger.name()
            );
            return false;
        };
        // Only a goodbye ends a track, a welcome or `on_connect` keeps it and its pause.
        if !trigger.is_leaving() && !self.player.is_idle() {
            debug!(
                "{} sound skipped, a track is playing or paused",
                trigger.name()
            );
            return false;
        }
        let sound = sound.clone();
        // An earlier event's sound is stopped by this one, its rest is dropped.
        self.waiting = None;
        match self.player.play_sound(sound) {
            Ok(()) => {
                // Songs added from now on wait for a welcome, a goodbye leaves them alone.
                self.queue_waits_for_welcome = !trigger.is_leaving();
                self.report();
                true
            }
            Err(err) => {
                warn!("the {} sound could not be played: {err}", trigger.name());
                false
            }
        }
    }

    /// The actions after the sound: move, description, nickname.
    pub(super) fn run_rest(&mut self, trigger: Trigger) {
        let event = self.events.event(trigger);
        let config = self.config();
        let description = event
            .description
            .as_ref()
            .map(|text| self.fill(trigger, text, &config.teamspeak.description, false));
        let nickname = event.nickname.as_ref().map(|text| {
            let name = self.fill(trigger, text, &config.teamspeak.nickname, false);
            chat::shorten(&name, MAX_NICKNAME_CHARS).into_owned()
        });
        let requests = [
            event.move_to.clone().map(TeamspeakRequest::Move),
            description.map(TeamspeakRequest::SetDescription),
            nickname.map(TeamspeakRequest::SetNickname),
        ];
        self.outbox.extend(requests.into_iter().flatten());
        self.events.actions_done(trigger, Instant::now());
    }

    /// A text of `trigger` with its placeholders filled in. `{default}` becomes `default`.
    /// The song comes from outside the bot, in a chat message it is escaped.
    fn fill(&self, trigger: Trigger, text: &Template, default: &str, chat_message: bool) -> String {
        // Validation allows the placeholders of a song only in `on_song_start`.
        let track = self
            .player
            .current()
            .filter(|_| trigger == Trigger::SongStart)
            .map(|current| current.track);
        text.render(|placeholder| {
            let value = match placeholder {
                Placeholder::Default => return Cow::Borrowed(default),
                Placeholder::Id => return Cow::Owned(self.number.get().to_string()),
                Placeholder::Song => track.map_or(Cow::Borrowed(""), TrackRef::display_name),
                Placeholder::Artist => Cow::Borrowed(
                    track
                        .and_then(|track| track.artist.as_deref())
                        .unwrap_or_default(),
                ),
                Placeholder::Track => Cow::Borrowed(track.map_or("", |track| track.title.as_str())),
                Placeholder::Source => {
                    Cow::Borrowed(track.map_or("", |track| track.location.source_name()))
                }
            };
            if chat_message && let Cow::Owned(escaped) = chat::escape(&value) {
                return Cow::Owned(escaped);
            }
            value
        })
    }

    /// The sound of an event ended, the rest of the event runs. Songs that waited for a
    /// welcome or `on_connect` start at the end of the turn, see `Bot::start_waiting_songs`.
    pub(super) fn sound_ended(&mut self) {
        let Some(trigger) = self.waiting.take() else {
            return;
        };
        self.rest_or_hold(trigger);
    }

    /// The sound was stopped before its end. Music that started ends a goodbye, otherwise
    /// the sound is only skipped and the rest runs.
    pub(super) fn sound_interrupted(&mut self) {
        let Some(trigger) = self.waiting.take() else {
            return;
        };
        if trigger.is_leaving() && self.player.is_playing() {
            debug!("{} interrupted by music, the bot stays", trigger.name());
            return;
        }
        self.rest_or_hold(trigger);
    }

    /// The rest of an event, after its sound or at once without one. A goodbye waits while
    /// songs are looked up, they may have been asked for just before or during it: the
    /// lookup would otherwise find the bot gone home, where the queue is cleared and the
    /// lookup with it.
    fn rest_or_hold(&mut self, trigger: Trigger) {
        if trigger.is_leaving() && !self.pending.is_empty() {
            debug!("{} waits for the songs being looked up", trigger.name());
            self.held_goodbye = Some(trigger);
            return;
        }
        self.run_rest(trigger);
    }

    /// The lookups a goodbye waited for are over and none of them brought songs, those
    /// end the wait at once, see `end_goodbye`. The bot leaves now, songs queued before the
    /// goodbye do not keep it. `!queue clear` ends the wait too.
    pub(super) fn release_goodbye(&mut self) {
        if !self.pending.is_empty() {
            return;
        }
        let Some(trigger) = self.held_goodbye.take() else {
            return;
        };
        self.run_rest(trigger);
    }

    /// Music wanted during a goodbye (`!play`, `!resume`, `!next`, `!queue jump`) ends it:
    /// the bot stays, the rest is dropped and the queue starts. Without tracks to play the
    /// goodbye goes on, or the bot would stay away from home with nothing to do.
    /// A goodbye whose sound is over and waits for lookups ends the same way.
    /// A welcome is not ended, the music waits for it.
    pub(super) fn end_goodbye(&mut self) {
        if self.waiting.is_some_and(Trigger::is_leaving) && !self.player.queue_is_empty() {
            debug!("music during a goodbye, the bot stays");
            self.player.stop_sound();
            self.player.start_queue();
            // After the queue started, so `sound_interrupted` sees the music and drops the rest.
            self.report();
        } else if self.has_music()
            && let Some(trigger) = self.held_goodbye.take()
        {
            debug!("songs came during {}, the bot stays", trigger.name());
            self.player.start_queue();
            // A goodbye without a sound leaves a song playing or paused, so the start of
            // music cannot end the event. Ended here, its timers start again.
            self.events.actions_done(trigger, Instant::now());
            self.report();
        }
    }

    /// Something plays or waits in the queue.
    fn has_music(&self) -> bool {
        !self.player.queue_is_empty() || self.player.is_playing()
    }
}

/// One track from a link, of the service the link is from. A playlist gives its first track.
/// The lookup takes a slot like `!play`: every bot of a fleet looks its sounds up at start.
async fn find_sound(config: &Config, slots: &Semaphore, url: Url) -> Result<TrackRef, String> {
    // Refused before the lookup, also when the channel is offline now.
    if let Ok(twitch::Target::Channel(_)) = twitch::parse_link(&url) {
        return Err("a live broadcast never ends, it cannot be an event sound".to_string());
    }
    if sources::link_source(&url) == SourceKind::Radio {
        return Err(
            "a link of another site plays as a radio, which never ends, it cannot be an event sound"
                .to_string(),
        );
    }
    let query = QueryType::Link(url);
    let _slot = slots.acquire().await.expect("never closed");
    let found = sources::resolve(
        config,
        &query,
        SearchKind::Track,
        None,
        NonZeroUsize::MIN,
        None,
    )
    .await?;
    if found.playlist.is_some() {
        warn!("an event sound is a playlist, only its first track plays");
    }
    let mut track = found
        .tracks
        .into_iter()
        .next()
        .ok_or_else(|| "the link has no track".to_string())?;
    // A YouTube video without a length is a live stream, or one whose length yt-dlp did not
    // find. Neither is sure to end, and the rest of the event waits for the end.
    if matches!(track.location, Location::Youtube { .. }) && track.duration.is_none() {
        return Err(
            "a YouTube video without a length may be a live stream, it cannot be an event sound"
                .to_string(),
        );
    }
    // The lookup is used for an hour, a sound stays for as long as the bot runs. Most of
    // its plays would come later, so its JSON would mostly hold memory.
    if let Location::Youtube { prefetched, .. } = &mut track.location {
        *prefetched = None;
    }
    Ok(track)
}

/// The file name for the log, the whole path when it has none.
fn file_title(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
