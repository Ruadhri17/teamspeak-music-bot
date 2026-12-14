use std::{borrow::Cow, ops::RangeInclusive, path::Path, time::Duration};

use crate::{
    audio::MAX_BUFFER,
    template::{Placeholder, Template},
};

use super::{
    AudioConfig, ChannelRef, Config, Destination, Event, EventVolume, EventsConfig, Sound,
    TeamspeakConfig, Trigger, Volume, duration::format as format_duration,
};

/// A page of `!queue` is one chat message, more entries would leave each title only
/// a few characters.
const MAX_PAGE_SIZE: usize = 30;
/// The most results of `!search`, ten lines of titles fit in one chat message.
const MAX_SEARCH_RESULTS: usize = 10;

/// Each bot is a TeamSpeak client with its own audio, a process this size is enough for a
/// large server.
pub const MAX_BOTS: u8 = 20;

/// TeamSpeak refuses nicknames outside this length (in characters).
pub(super) const NICKNAME_LEN: RangeInclusive<usize> = 3..=30;

const EMPTY: &str = "must not be empty";
const EMPTY_OPTIONAL: &str = "must not be empty, remove the line to turn it off";

#[derive(Debug, thiserror::Error)]
#[error("{field}: {reason}")]
pub struct ValidationError {
    pub field: &'static str,
    pub reason: String,
}

/// Returns the first broken rule.
pub fn validate(config: &Config) -> Result<(), ValidationError> {
    teamspeak(&config.teamspeak)?;
    audio(&config.audio)?;
    events(&config.events, config.audio.max_volume)?;

    not_empty_path("paths.state_dir", &config.paths.state_dir)?;
    not_empty_path("paths.secrets_file", &config.paths.secrets_file)?;
    not_empty_path("paths.ffmpeg_path", &config.paths.ffmpeg_path)?;
    not_empty_path("paths.yt_dlp_path", &config.paths.yt_dlp_path)?;
    optional_path("teamspeak.avatar", config.teamspeak.avatar.as_deref())?;
    optional_path(
        "sources.local.music_dir",
        config.sources.local.music_dir.as_deref(),
    )?;
    optional_path(
        "sources.youtube.cookies_file",
        config.sources.youtube.cookies_file.as_deref(),
    )?;

    ensure(
        config.sources.search_results.get() <= MAX_SEARCH_RESULTS,
        "sources.search_results",
        || format!("must be at most {MAX_SEARCH_RESULTS}, the results are one chat message"),
    )?;
    ensure(
        config.queue.show_page_size.get() <= MAX_PAGE_SIZE,
        "queue.show_page_size",
        || format!("must be at most {MAX_PAGE_SIZE}, a page is one chat message"),
    )?;

    ensure(config.fleet.bots.get() <= MAX_BOTS, "fleet.bots", || {
        format!("must be at most {MAX_BOTS}")
    })?;
    ensure(config.fleet.ready.get() <= MAX_BOTS, "fleet.ready", || {
        format!("must be at most {MAX_BOTS}")
    })?;

    // `tokio::time::interval` panics on a zero period.
    positive("logging.metrics_interval", config.logging.metrics_interval)
}

fn teamspeak(ts: &TeamspeakConfig) -> Result<(), ValidationError> {
    not_blank("teamspeak.address", &ts.address)?;
    not_blank("teamspeak.nickname", &ts.nickname)?;
    let nickname = id_only("teamspeak.nickname", &ts.nickname)?;
    nickname_fits("teamspeak.nickname", &nickname)?;
    id_only("teamspeak.description", &ts.description)?;

    not_empty_path("teamspeak.identity_file", &ts.identity_file)?;

    if let Some(ChannelRef::Name(name)) = &ts.home_channel {
        not_blank("teamspeak.home_channel", name)?;
    }
    Ok(())
}

fn audio(audio: &AudioConfig) -> Result<(), ValidationError> {
    ensure(
        audio.default_volume <= audio.max_volume,
        "audio.default_volume",
        || {
            format!(
                "must not be greater than audio.max_volume ({} > {})",
                audio.default_volume.get(),
                audio.max_volume.get()
            )
        },
    )?;

    ensure(audio.max_buffer <= MAX_BUFFER, "audio.max_buffer", || {
        format!("must not be greater than {}", format_duration(MAX_BUFFER))
    })?;
    positive("audio.max_buffer", audio.max_buffer)?;

    ensure(
        audio.start_buffer <= audio.max_buffer,
        "audio.start_buffer",
        || {
            format!(
                "must not be greater than audio.max_buffer ({} > {})",
                format_duration(audio.start_buffer),
                format_duration(audio.max_buffer)
            )
        },
    )
}

fn events(events: &EventsConfig, max_volume: Volume) -> Result<(), ValidationError> {
    // A zero delay would make the bot leave as soon as playback stops or the channel empties.
    positive("events.on_idle.delay", events.on_idle.delay)?;
    positive("events.on_alone.delay", events.on_alone.delay)?;

    for trigger in Trigger::ALL {
        let song_start = trigger == Trigger::SongStart;
        event(
            events.event(trigger),
            event_fields(trigger),
            max_volume,
            song_start,
        )?;
    }
    if let Some(message) = &events.on_disconnect.message {
        optional_text("events.on_disconnect.message", Some(message))?;
        id_only("events.on_disconnect.message", message)?;
    }
    Ok(())
}

/// The full names of the fields of one event, errors need them `'static`.
struct EventFields {
    set_volume: &'static str,
    message: &'static str,
    avatar: &'static str,
    sound: &'static str,
    move_to: &'static str,
    description: &'static str,
    nickname: &'static str,
}

/// The fields of `trigger`'s section. A match, so a new event does not build without its
/// names, a test keeps them equal to `Trigger::name`.
fn event_fields(trigger: Trigger) -> EventFields {
    match trigger {
        Trigger::Connect => fields!("on_connect"),
        Trigger::Idle => fields!("on_idle"),
        Trigger::Alone => fields!("on_alone"),
        Trigger::Party => fields!("on_party"),
        Trigger::SongStart => fields!("on_song_start"),
    }
}

/// `EventFields` of `[events.<name>]`.
macro_rules! fields {
    ($name:literal) => {
        EventFields {
            set_volume: concat!("events.", $name, ".set_volume"),
            message: concat!("events.", $name, ".message"),
            avatar: concat!("events.", $name, ".avatar"),
            sound: concat!("events.", $name, ".sound"),
            move_to: concat!("events.", $name, ".move_to"),
            description: concat!("events.", $name, ".description"),
            nickname: concat!("events.", $name, ".nickname"),
        }
    };
}
use fields;

/// `song_start` is `on_song_start`: the only event with a song for its placeholders and
/// its picture, and the only one without a sound, its song already plays.
/// An empty `description` is valid, it clears the description. `set_volume` has the limit
/// of `!volume`.
fn event(
    event: &Event,
    fields: EventFields,
    max_volume: Volume,
    song_start: bool,
) -> Result<(), ValidationError> {
    if let Some(EventVolume::Set(volume)) = event.set_volume {
        ensure(volume <= max_volume, fields.set_volume, || {
            format!(
                "must not be greater than audio.max_volume ({} > {})",
                volume.get(),
                max_volume.get()
            )
        })?;
    }
    optional_text(fields.message, event.message.as_ref().map(Template::as_str))?;
    placeholders(fields.message, event.message.as_ref(), song_start, false)?;
    match &event.sound {
        Some(_) if song_start => {
            return Err(ValidationError {
                field: fields.sound,
                reason: "on_song_start cannot play a sound, the song already plays".into(),
            });
        }
        Some(Sound::File(path)) => optional_path(fields.sound, Some(path))?,
        _ => {}
    }
    ensure(event.avatar.is_none() || song_start, fields.avatar, || {
        "only on_song_start has a song to show".into()
    })?;
    if let Some(Destination::Channel(ChannelRef::Name(name))) = &event.move_to {
        not_blank(fields.move_to, name)?;
    }
    placeholders(
        fields.description,
        event.description.as_ref(),
        song_start,
        true,
    )?;
    if let Some(name) = &event.nickname {
        optional_text(fields.nickname, Some(name.as_str()))?;
        placeholders(fields.nickname, Some(name), song_start, true)?;
        // With other placeholders the length is known only when the event runs, the bot cuts
        // it then. `{id}` is known now.
        if name
            .placeholders()
            .all(|placeholder| placeholder == Placeholder::Id)
        {
            nickname_fits(fields.nickname, name)?;
        }
    }
    Ok(())
}

/// `{id}` fits every text. `{song}`, `{artist}`, `{track}` and `{source}` need the song of
/// `on_song_start`, `{default}` needs a field of an event with a value in `[teamspeak]`.
fn placeholders(
    field: &'static str,
    text: Option<&Template>,
    song: bool,
    default: bool,
) -> Result<(), ValidationError> {
    for placeholder in text.into_iter().flat_map(Template::placeholders) {
        let (allowed, only) = match placeholder {
            Placeholder::Song | Placeholder::Artist | Placeholder::Track | Placeholder::Source => {
                (song, "in on_song_start")
            }
            Placeholder::Default => (default, "in the description and nickname of an event"),
            Placeholder::Id => continue,
        };
        ensure(allowed, field, || {
            format!("{{{}}} works only {only}", placeholder.name())
        })?;
    }
    Ok(())
}

/// `text`, a text of `[teamspeak]` or the disconnect message, as a template. These are
/// filled in when the config is read, so they may hold only `{id}`.
fn id_only(field: &'static str, text: &str) -> Result<Template, ValidationError> {
    let template = text.parse::<Template>().map_err(|err| ValidationError {
        field,
        reason: format!(
            "unknown placeholder {{{}}}, here only {{id}} works, write {{{{ and }}}} for a \
             brace of the text",
            err.name()
        ),
    })?;
    placeholders(field, Some(&template), false, false)?;
    Ok(template)
}

/// `nickname`, which holds no placeholder but `{id}`, fits the limit for every bot: `{id}`
/// with the fewest and with the most digits a bot number has.
fn nickname_fits(field: &'static str, nickname: &Template) -> Result<(), ValidationError> {
    let has_id = nickname.placeholders().next().is_some();
    for id in [1, MAX_BOTS] {
        let id = id.to_string();
        let len = nickname
            .render(|_| Cow::Borrowed(id.as_str()))
            .chars()
            .count();
        ensure(NICKNAME_LEN.contains(&len), field, || {
            let counted = if has_id {
                format!(" with {{id}} as {id}")
            } else {
                String::new()
            };
            format!(
                "must be {} to {} characters long (has {len}{counted})",
                NICKNAME_LEN.start(),
                NICKNAME_LEN.end()
            )
        })?;
    }
    Ok(())
}

fn positive(field: &'static str, duration: Duration) -> Result<(), ValidationError> {
    ensure(!duration.is_zero(), field, || {
        "must be greater than 0".into()
    })
}

fn ensure(
    ok: bool,
    field: &'static str,
    reason: impl FnOnce() -> String,
) -> Result<(), ValidationError> {
    if ok {
        Ok(())
    } else {
        Err(ValidationError {
            field,
            reason: reason(),
        })
    }
}

/// Rejects empty and whitespace-only text.
fn not_blank(field: &'static str, value: &str) -> Result<(), ValidationError> {
    ensure(!value.trim().is_empty(), field, || EMPTY.into())
}

fn not_empty_path(field: &'static str, path: &Path) -> Result<(), ValidationError> {
    ensure(!path.as_os_str().is_empty(), field, || EMPTY.into())
}

/// `None` disables the feature, `Some("")` is rejected as a likely mistake.
fn optional_text(field: &'static str, value: Option<&str>) -> Result<(), ValidationError> {
    value.map_or(Ok(()), |value| {
        ensure(!value.trim().is_empty(), field, || EMPTY_OPTIONAL.into())
    })
}

fn optional_path(field: &'static str, path: Option<&Path>) -> Result<(), ValidationError> {
    path.map_or(Ok(()), |path| {
        ensure(!path.as_os_str().is_empty(), field, || {
            EMPTY_OPTIONAL.into()
        })
    })
}
