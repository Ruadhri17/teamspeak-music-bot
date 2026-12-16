use std::{fs, num::NonZeroU8, path::Path, time::Duration};

use super::harness::{Harness, on_channel};
use crate::{
    config::{BotNumber, Config, Destination, Event, EventVolume, Sound, Volume},
    events::{Action, Trigger},
    teamspeak::{CurrentChannel, ReplyTo, TeamspeakRequest},
    template::Template,
};

fn text(text: &str) -> Option<Template> {
    Some(text.parse().unwrap())
}

const GO_HOME: TeamspeakRequest = TeamspeakRequest::Move(Destination::Home);

fn say(text: &str) -> TeamspeakRequest {
    TeamspeakRequest::SendMessage {
        to: ReplyTo::Channel,
        text: text.to_owned(),
    }
}

fn describe(text: &str) -> TeamspeakRequest {
    TeamspeakRequest::SetDescription(text.to_owned())
}

fn with_sounds() -> Harness {
    Harness::with_config_in(sounds)
}

fn sounds(config: &mut Config, dir: &Path) {
    let goodbye = Event {
        delay: Duration::from_secs(60),
        message: text("bye"),
        sound: Some(Sound::File(dir.join("bye.wav"))),
        move_to: Some(Destination::Home),
        ..Event::default()
    };
    config.events.on_alone = goodbye.clone();
    config.events.on_idle = goodbye;
    config.events.on_party = Event {
        sound: Some(Sound::File(dir.join("hi.wav"))),
        description: text("hello"),
        ..Event::default()
    };
}

fn alone() -> Action {
    Action::Run(Trigger::Alone)
}

fn party() -> Action {
    Action::Run(Trigger::Party)
}

#[tokio::test]
async fn goodbye_plays_its_sound_then_goes_home() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    assert_eq!(h.teamspeak_requests(), [say("bye")]);
    assert_eq!(h.sound(), Some("bye.wav"));
    h.sound_heard();
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_decoded_sound_waits_until_it_is_heard() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    let id = h.current_id();
    h.finish_current();
    assert!(h.teamspeak_requests().is_empty());
    assert_eq!(h.sound(), Some("bye.wav"));
    h.played(id);
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
}

#[tokio::test]
async fn the_played_end_of_a_stopped_sound_changes_nothing() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    let old = h.current_id();
    h.run(&[Action::Moved { home: false }]);
    h.played(old);
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn the_played_end_of_a_track_is_not_the_end_of_a_sound() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3"]).await;
    let first = h.current_id();
    h.finish_current();
    h.played(first);
    assert_eq!(h.playing(), Some("b"));
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn without_a_sound_the_rest_runs_at_once() {
    let mut h = Harness::with_config(|config| {
        config.events.on_alone = Event {
            delay: Duration::from_secs(60),
            move_to: Some(Destination::Home),
            nickname: text("Resting Bot"),
            ..Event::default()
        };
    });
    h.run(&[alone()]);
    assert_eq!(
        h.teamspeak_requests(),
        [GO_HOME, TeamspeakRequest::SetNickname("Resting Bot".into())]
    );
}

#[tokio::test]
async fn an_event_without_actions_does_nothing() {
    let mut h = Harness::with_config(|config| {
        config.events.on_alone = Event {
            delay: Duration::from_secs(60),
            ..Event::default()
        };
    });
    h.run(&[alone()]);
    assert!(h.teamspeak_requests().is_empty());
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_sound_is_not_music() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    assert!(!h.bot.player.is_playing());
    assert_eq!(h.send("!current"), Some("nothing is playing".into()));
    assert_eq!(h.send("!queue"), Some("the queue is empty".into()));
    assert_eq!(h.send("!pause"), None);
    assert_eq!(h.sound(), Some("bye.wav"));
}

#[tokio::test]
async fn a_new_song_ends_the_goodbye_and_the_bot_stays() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    h.add(&["a.mp3"]).await;
    assert_eq!(h.playing(), Some("a"));
    assert!(h.teamspeak_requests().is_empty());
    h.finish_current();
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn resume_ends_the_goodbye_when_songs_wait() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.run(&[alone()]);
    assert_eq!(h.sound(), Some("bye.wav"));
    h.teamspeak_requests();
    assert_eq!(h.send("!resume"), None);
    assert_eq!(h.playing(), Some("b"));
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn resume_with_an_empty_queue_keeps_the_goodbye() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!resume").as_deref(), Some("the queue is empty"));
    assert_eq!(h.sound(), Some("bye.wav"));
    h.sound_heard();
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
}

#[tokio::test]
async fn next_skips_the_goodbye_sound_and_the_bot_leaves() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
    assert!(h.is_idle());
}

#[tokio::test]
async fn queue_clear_skips_the_goodbye_sound_and_the_bot_leaves() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!queue clear"), None);
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
}

#[tokio::test]
async fn moving_the_bot_drops_the_rest() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    h.run(&[Action::Moved { home: false }]);
    assert!(h.is_idle());
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn moving_the_bot_elsewhere_keeps_the_music_playing() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.run(&[Action::Moved { home: false }]);
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.queued(), ["b"]);
}

#[tokio::test]
async fn a_late_end_of_a_stopped_sound_changes_nothing() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    let old = h.current_id();
    h.run(&[Action::Moved { home: false }]);
    h.bot.finished(crate::player::Ended {
        id: old,
        failure: None,
        end_frame: true,
    });
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn arriving_home_clears_the_queue() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.run(&[Action::Moved { home: true }]);
    assert!(h.is_idle());
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn alone_at_home_stops_the_music() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.run(&[Action::StopAtHome]);
    assert!(h.is_idle());
    assert!(h.queued().is_empty());
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn songs_wait_for_the_welcome_and_start_after_it() {
    let mut h = with_sounds();
    h.run(&[party()]);
    assert_eq!(h.sound(), Some("hi.wav"));
    h.add(&["a.mp3"]).await;
    assert_eq!(h.sound(), Some("hi.wav"));
    assert_eq!(h.queued(), ["a"]);
    h.sound_heard();
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.teamspeak_requests(), [describe("hello")]);
}

#[tokio::test]
async fn an_interrupted_welcome_still_runs_the_rest() {
    let mut h = with_sounds();
    h.run(&[party()]);
    h.add(&["a.mp3"]).await;
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.teamspeak_requests(), [describe("hello")]);
}

#[tokio::test]
async fn a_paused_track_keeps_its_pause_and_skips_the_welcome_sound() {
    let mut h = with_sounds();
    h.add(&["a.mp3"]).await;
    h.send("!pause");
    h.run(&[party()]);
    assert_eq!(h.paused(), Some("a"));
    assert_eq!(h.sound(), None);
    assert_eq!(h.teamspeak_requests(), [describe("hello")]);
}

#[tokio::test]
async fn a_goodbye_replaces_a_paused_track() {
    let mut h = with_sounds();
    h.add(&["a.mp3"]).await;
    h.send("!pause");
    h.run(&[Action::Run(Trigger::Idle)]);
    assert_eq!(h.paused(), None);
    assert_eq!(h.sound(), Some("bye.wav"));
    assert!(!h.control().paused);
}

#[tokio::test]
async fn a_second_event_sound_drops_the_rest_of_the_first() {
    let mut h = with_sounds();
    h.run(&[party()]);
    h.run(&[alone()]);
    assert_eq!(h.sound(), Some("bye.wav"));
    h.teamspeak_requests();
    h.sound_heard();
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
}

#[tokio::test]
async fn a_missing_sound_file_runs_the_rest_at_once() {
    let mut h = with_sounds();
    fs::remove_file(h.dir.path().join("bye.wav")).unwrap();
    h.run(&[alone()]);
    assert_eq!(h.teamspeak_requests(), [say("bye"), GO_HOME]);
    assert!(h.is_idle());
}

#[tokio::test]
async fn a_failed_sound_still_runs_the_rest() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    let id = h.current_id();
    h.bot.finished(crate::player::Ended {
        id,
        failure: Some("playback failed".into()),
        end_frame: true,
    });
    assert!(h.teamspeak_requests().is_empty());
    h.played(id);
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
}

#[tokio::test]
async fn a_sound_whose_thread_panicked_runs_the_rest_at_once() {
    let mut h = with_sounds();
    h.run(&[alone()]);
    h.teamspeak_requests();
    let id = h.current_id();
    h.bot.finished(crate::player::Ended {
        id,
        failure: Some("playback failed".into()),
        end_frame: false,
    });
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
    assert!(h.control().min_stream_id > id.0);
}

#[tokio::test]
async fn entering_a_channel_with_people_welcomes_them() {
    let mut h = with_sounds();
    h.channel(CurrentChannel {
        id: 1,
        at_home: true,
        others: 0,
    });
    h.channel(CurrentChannel {
        id: 2,
        at_home: false,
        others: 2,
    });
    assert_eq!(h.sound(), Some("hi.wav"));
    assert!(h.outbox().is_empty());
}

#[tokio::test]
async fn the_event_message_is_sent_as_written() {
    let mut h = Harness::with_config(|config| {
        config.events.on_party = Event {
            message: text("[b]Hi[/b] everyone"),
            ..Event::default()
        };
    });
    h.run(&[party()]);
    assert_eq!(h.outbox(), on_channel("[b]Hi[/b] everyone"));
}

#[tokio::test]
async fn next_with_songs_waiting_ends_the_goodbye_and_the_bot_stays() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3"]).await;
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.playing(), Some("b"));
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn jump_ends_the_goodbye_and_the_bot_stays() {
    let mut h = with_sounds();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!queue jump 2"), None);
    assert_eq!(h.playing(), Some("c"));
    assert!(h.queued().is_empty());
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn a_finished_leaving_event_lets_the_bot_welcome_people_again() {
    let mut h = Harness::with_config_in(|config, dir| {
        config.events.on_alone = Event {
            delay: Duration::from_secs(60),
            message: text("anyone there?"),
            ..Event::default()
        };
        config.events.on_party = Event {
            sound: Some(Sound::File(dir.join("hi.wav"))),
            ..Event::default()
        };
    });
    h.channel(CurrentChannel {
        id: 1,
        at_home: true,
        others: 0,
    });
    h.channel(CurrentChannel {
        id: 2,
        at_home: false,
        others: 0,
    });
    let later = tokio::time::Instant::now() + Duration::from_secs(61);
    let actions = h.bot.events.tick(h.bot.player.is_playing(), later);
    assert_eq!(actions, [alone()]);
    h.bot.run_actions(actions);
    assert_eq!(h.outbox(), on_channel("anyone there?"));
    h.channel(CurrentChannel {
        id: 2,
        at_home: false,
        others: 1,
    });
    assert_eq!(h.sound(), Some("hi.wav"));
}

fn song_start(event: Event) -> Harness {
    Harness::with_config(|config| {
        config.teamspeak.nickname = "Music Bot".into();
        config.teamspeak.description = "Drag me to your channel".into();
        config.events.on_song_start = event;
    })
}

#[tokio::test]
async fn song_start_fills_in_the_song_and_its_source() {
    let mut h = song_start(Event {
        message: text("Now playing: {song} from {source}"),
        description: text("{default} | {song}"),
        ..Event::default()
    });
    h.add(&["a.mp3"]).await;
    assert_eq!(
        h.teamspeak_requests(),
        [
            say("Now playing: a from local file"),
            describe("Drag me to your channel | a")
        ]
    );
    h.finish_current();
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn song_start_runs_for_every_song() {
    let mut h = song_start(Event {
        message: text("Now playing: {song}"),
        ..Event::default()
    });
    h.add(&["a.mp3", "b.mp3"]).await;
    assert_eq!(h.outbox(), on_channel("Now playing: a"));
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.outbox(), on_channel("Now playing: b"));
}

#[tokio::test]
async fn song_start_waits_until_the_song_is_heard() {
    let mut h = song_start(Event {
        message: text("Now playing: {song}"),
        ..Event::default()
    });
    h.add(&["a.mp3", "b.mp3"]).await;
    assert_eq!(h.outbox(), on_channel("Now playing: a"));
    let a = h.current_id();
    h.finish_current();
    assert!(h.outbox().is_empty());
    h.played(a);
    assert_eq!(h.outbox(), on_channel("Now playing: b"));
}

#[tokio::test]
async fn song_start_runs_for_a_song_skipped_to_during_the_end_of_the_last() {
    let mut h = song_start(Event {
        message: text("Now playing: {song}"),
        ..Event::default()
    });
    h.add(&["a.mp3", "b.mp3"]).await;
    assert_eq!(h.outbox(), on_channel("Now playing: a"));
    h.finish_current();
    assert!(h.outbox().is_empty());
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.outbox(), on_channel("Now playing: b"));
}

#[tokio::test]
async fn the_song_in_a_message_is_escaped() {
    let mut h = song_start(Event {
        message: text("[b]{song}[/b]"),
        ..Event::default()
    });
    fs::write(h.dir.path().join("[url=x]y[_url].mp3"), b"audio").unwrap();
    h.add(&["[url=x]y[_url].mp3"]).await;
    assert_eq!(h.outbox(), on_channel("[b]\\[url=x\\]y\\[_url\\][/b]"));
}

#[tokio::test]
async fn a_long_nickname_is_cut() {
    let mut h = song_start(Event {
        nickname: text("{default} | {song}"),
        ..Event::default()
    });
    let name = "a very long title of a song that goes on";
    fs::write(h.dir.path().join(format!("{name}.mp3")), b"audio").unwrap();
    h.add(&[&format!("{name}.mp3")]).await;
    assert_eq!(
        h.teamspeak_requests(),
        [TeamspeakRequest::SetNickname(
            "Music Bot | a very long title…".into()
        )]
    );
}

#[tokio::test]
async fn a_nickname_is_cut_to_what_the_server_takes() {
    let mut h = song_start(Event {
        nickname: text("{default} | {song}"),
        ..Event::default()
    });
    let name = "averylongtitleofasongthatgoeson";
    fs::write(h.dir.path().join(format!("{name}.mp3")), b"audio").unwrap();
    h.add(&[&format!("{name}.mp3")]).await;
    let [TeamspeakRequest::SetNickname(nickname)] = &h.teamspeak_requests()[..] else {
        panic!("no nickname");
    };
    assert_eq!(nickname, "Music Bot | averylongtitleofa…");
    assert_eq!(nickname.chars().count(), 30);
}

#[tokio::test]
async fn song_start_is_skipped_when_the_song_is_gone() {
    let mut h = song_start(Event {
        delay: Duration::from_secs(5),
        message: text("Now playing: {song}"),
        ..Event::default()
    });
    h.add(&["a.mp3"]).await;
    h.send("!queue clear");
    let later = tokio::time::Instant::now() + Duration::from_secs(6);
    let actions = h.bot.events.tick(h.bot.player.is_playing(), later);
    assert_eq!(actions, [Action::Run(Trigger::SongStart)]);
    h.bot.run_actions(actions);
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn an_event_sound_is_not_a_song_start() {
    let mut h = Harness::with_config_in(|config, dir| {
        config.events.on_party.sound = Some(Sound::File(dir.join("hi.wav")));
        config.events.on_song_start.message = text("Now playing: {song}");
    });
    h.run(&[party()]);
    assert_eq!(h.sound(), Some("hi.wav"));
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn connecting_runs_on_connect() {
    let mut h = Harness::with_config(|config| {
        config.teamspeak.nickname = "Music Bot".into();
        config.events.on_connect = Event {
            message: text("Hello!"),
            nickname: text("{default}"),
            ..Event::default()
        };
    });
    h.connected();
    assert_eq!(
        h.teamspeak_requests(),
        [
            say("Hello!"),
            TeamspeakRequest::SetNickname("Music Bot".into())
        ]
    );
}

#[tokio::test]
async fn id_in_an_event_is_the_number_of_the_bot() {
    let mut h = Harness::with_config(|config| {
        config.teamspeak.nickname = "Music Bot 2".into();
        config.events.on_connect = Event {
            message: text("bot {id} is here, {{id}} stays"),
            nickname: text("{default} | {id}"),
            ..Event::default()
        };
    });
    h.bot.number = BotNumber::from(NonZeroU8::new(2).unwrap());
    h.connected();
    assert_eq!(
        h.teamspeak_requests(),
        [
            say("bot 2 is here, {id} stays"),
            TeamspeakRequest::SetNickname("Music Bot 2 | 2".into())
        ]
    );
}

#[tokio::test]
async fn the_connect_sound_keeps_the_music_playing() {
    let mut h = Harness::with_config_in(|config, dir| {
        config.events.on_connect.sound = Some(Sound::File(dir.join("hi.wav")));
    });
    h.add(&["a.mp3", "b.mp3"]).await;
    h.connected();
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.sound(), None);
}

#[tokio::test]
async fn songs_wait_for_the_connect_sound() {
    let mut h = Harness::with_config_in(|config, dir| {
        config.events.on_connect.sound = Some(Sound::File(dir.join("hi.wav")));
    });
    h.connected();
    assert_eq!(h.sound(), Some("hi.wav"));
    h.add(&["a.mp3"]).await;
    assert_eq!(h.queued(), ["a"]);
    h.sound_heard();
    assert_eq!(h.playing(), Some("a"));
}

fn percent(volume: u8) -> Volume {
    Volume::new(volume).unwrap()
}

fn with_volumes() -> Harness {
    Harness::with_config_in(|config, dir| {
        config.audio.default_volume = percent(40);
        config.events.on_alone = Event {
            delay: Duration::from_secs(60),
            set_volume: Some(EventVolume::Default),
            sound: Some(Sound::File(dir.join("bye.wav"))),
            move_to: Some(Destination::Home),
            ..Event::default()
        };
        config.events.on_party = Event {
            set_volume: Some(EventVolume::Set(percent(80))),
            sound: Some(Sound::File(dir.join("hi.wav"))),
            ..Event::default()
        };
        config.events.on_connect = Event {
            set_volume: Some(EventVolume::Set(percent(10))),
            ..Event::default()
        };
    })
}

#[tokio::test]
async fn the_event_sound_plays_with_its_volume() {
    let mut h = with_volumes();
    h.run(&[party()]);
    assert_eq!(h.sound(), Some("hi.wav"));
    assert_eq!(h.control().volume, percent(80));
}

#[tokio::test]
async fn the_volume_stays_after_the_sound() {
    let mut h = with_volumes();
    h.run(&[party()]);
    h.sound_heard();
    h.add(&["a.mp3"]).await;
    assert_eq!(h.playing(), Some("a"));
    assert_eq!(h.control().volume, percent(80));
}

#[tokio::test]
async fn the_default_brings_back_the_configured_volume() {
    let mut h = with_volumes();
    assert_eq!(h.send("!volume 90"), None);
    h.run(&[alone()]);
    assert_eq!(h.control().volume, percent(40));
    assert_eq!(h.send("!volume"), Some("volume: 40".to_owned()));
}

#[tokio::test]
async fn an_event_without_a_sound_sets_the_volume_at_once() {
    let mut h = with_volumes();
    h.run(&[Action::Run(Trigger::Connect)]);
    assert_eq!(h.control().volume, percent(10));
}

#[tokio::test]
async fn a_goodbye_ended_by_music_has_set_the_volume_already() {
    let mut h = with_volumes();
    assert_eq!(h.send("!volume 90"), None);
    h.run(&[alone()]);
    h.teamspeak_requests();
    h.add(&["a.mp3"]).await;
    assert_eq!(h.playing(), Some("a"));
    assert!(h.teamspeak_requests().is_empty());
    assert_eq!(h.control().volume, percent(40));
}

#[tokio::test]
async fn without_set_volume_events_leave_the_volume_alone() {
    let mut h = with_sounds();
    assert_eq!(h.send("!volume 90"), None);
    h.run(&[party()]);
    h.run(&[alone()]);
    h.sound_heard();
    assert_eq!(h.control().volume, percent(90));
}

fn home_channel() -> CurrentChannel {
    CurrentChannel {
        id: 1,
        at_home: true,
        others: 0,
    }
}

fn room_with_people(id: u64) -> CurrentChannel {
    CurrentChannel {
        id,
        at_home: false,
        others: 1,
    }
}

#[tokio::test]
async fn a_song_that_starts_when_the_idle_time_is_up_keeps_playing() {
    let mut h = Harness::new();
    let past = tokio::time::Instant::now() - Duration::from_secs(10 * 60 + 1);
    h.bot.events.channel(home_channel(), false, past);
    h.bot.events.channel(room_with_people(2), false, past);
    h.add(&["a.mp3"]).await;
    assert_eq!(h.playing(), Some("a"));
    assert!(h.teamspeak_requests().is_empty());
}

fn with_welcomes(party_sound: bool) -> Harness {
    Harness::with_config_in(|config, dir| {
        config.events.on_connect = Event {
            sound: Some(Sound::File(dir.join("hi.wav"))),
            ..Event::default()
        };
        config.events.on_party = Event {
            sound: party_sound.then(|| Sound::File(dir.join("bye.wav"))),
            ..Event::default()
        };
    })
}

async fn welcome_with_a_song_waiting(h: &mut Harness) {
    h.channel(home_channel());
    h.connected();
    assert_eq!(h.sound(), Some("hi.wav"));
    h.add(&["a.mp3"]).await;
    assert_eq!(h.queued(), ["a"]);
}

#[tokio::test]
async fn a_move_during_the_welcome_starts_the_songs_that_waited() {
    let mut h = with_welcomes(false);
    welcome_with_a_song_waiting(&mut h).await;
    h.channel(room_with_people(2));
    assert_eq!(h.sound(), None);
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn a_move_during_the_welcome_to_a_new_welcome_waits_for_it() {
    let mut h = with_welcomes(true);
    welcome_with_a_song_waiting(&mut h).await;
    h.channel(room_with_people(2));
    assert_eq!(h.sound(), Some("bye.wav"));
    assert_eq!(h.queued(), ["a"]);
    h.sound_heard();
    assert_eq!(h.playing(), Some("a"));
}

#[tokio::test]
async fn a_move_home_during_the_welcome_clears_the_songs() {
    let mut h = with_welcomes(false);
    h.channel(room_with_people(2));
    h.connected();
    assert_eq!(h.sound(), Some("hi.wav"));
    h.add(&["a.mp3"]).await;
    h.channel(home_channel());
    assert!(h.is_idle());
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn a_visit_home_in_between_clears_the_queue() {
    let mut h = Harness::new();
    h.channel(home_channel());
    h.channel(room_with_people(2));
    h.add(&["a.mp3", "b.mp3"]).await;
    h.channel(home_channel());
    h.channel(room_with_people(2));
    assert!(h.is_idle());
    assert!(h.queued().is_empty());
}

#[tokio::test]
async fn a_move_before_the_end_of_the_goodbye_drops_the_goodbye() {
    let mut h = with_sounds();
    h.channel(home_channel());
    h.channel(room_with_people(2));
    h.run(&[alone()]);
    let goodbye = h.current_id();
    h.teamspeak_requests();
    h.channel(room_with_people(3));
    h.played(goodbye);
    assert!(!h.teamspeak_requests().contains(&GO_HOME));
}

#[tokio::test]
async fn songs_do_not_start_by_themselves_after_a_goodbye() {
    let mut h = with_sounds();
    h.channel(home_channel());
    h.channel(room_with_people(2));
    h.add(&["a.mp3", "b.mp3"]).await;
    h.run(&[alone()]);
    assert_eq!(h.sound(), Some("bye.wav"));
    h.teamspeak_requests();
    h.sound_heard();
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
    assert_eq!(h.playing(), None);
    assert_eq!(h.queued(), ["a", "b"]);
}

#[tokio::test]
async fn a_goodbye_during_the_welcome_leaves_the_songs_alone() {
    let mut h = with_welcomes(false);
    welcome_with_a_song_waiting(&mut h).await;
    h.run(&[alone()]);
    h.sound_heard();
    assert_eq!(h.playing(), None);
}

const MUSIC_TRACK: &str = r#"printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "Get Lucky (Official Audio)", "track": "Get Lucky", "artists": ["Daft Punk", "Pharrell Williams"]}'"#;

#[tokio::test]
async fn song_start_fills_in_the_artist_and_the_track() {
    let mut h = Harness::with_yt_dlp_and(MUSIC_TRACK, |config| {
        config.events.on_song_start = Event {
            message: text("{song} | {track} by {artist}"),
            ..Event::default()
        };
    });
    h.add(&["get lucky"]).await;
    assert_eq!(
        h.outbox(),
        on_channel(
            "Daft Punk, Pharrell Williams - Get Lucky | Get Lucky by Daft Punk, Pharrell Williams"
        )
    );
    assert_eq!(
        h.send("!current").as_deref(),
        Some(
            "Daft Punk, Pharrell Williams - Get Lucky ([url=https://www.youtube.com/watch?v=aaaaaaaaaaa]YouTube[/url], 0:00)"
        )
    );
}

#[tokio::test]
async fn a_song_without_an_artist_leaves_it_empty() {
    let mut h = song_start(Event {
        message: text("[{artist}] {track}"),
        ..Event::default()
    });
    h.add(&["a.mp3"]).await;
    assert_eq!(h.outbox(), on_channel("[] a"));
}

#[tokio::test]
async fn the_artist_and_the_track_are_escaped_only_in_a_message() {
    let mut h = Harness::with_yt_dlp_and(
        r#"printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "x", "track": "[b]y[/b]", "artists": ["[i]z"]}'"#,
        |config| {
            config.events.on_song_start = Event {
                message: text("{artist}: {track}"),
                description: text("{artist}: {track}"),
                ..Event::default()
            };
        },
    );
    h.add(&["x"]).await;
    assert_eq!(
        h.teamspeak_requests(),
        [
            say("\\[i\\]z: \\[b\\]y\\[/b\\]"),
            describe("[i]z: [b]y[/b]")
        ]
    );
}

const SLOW_YT_DLP: &str = r#"
for arg; do target=$arg; done
phrase=${target#ytsearch5:}
sleep 0.3
case $phrase in
    fail*) echo "ERROR: [youtube] something went wrong" >&2; exit 1 ;;
esac
printf '{"_type": "video", "id": "aaaaaaaaaaa", "title": "%s"}' "$phrase"
"#;

fn with_slow_lookups() -> Harness {
    Harness::with_yt_dlp_in(SLOW_YT_DLP, sounds)
}

fn with_slow_lookups_and_a_silent_goodbye() -> Harness {
    Harness::with_yt_dlp_in(SLOW_YT_DLP, |config, dir| {
        sounds(config, dir);
        config.events.on_alone.sound = None;
        config.events.on_party = Event::default();
    })
}

#[tokio::test]
async fn a_song_asked_for_during_the_goodbye_keeps_the_bot_however_slow_its_lookup() {
    let mut h = with_slow_lookups();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play song"), None);
    h.sound_heard();
    assert!(h.teamspeak_requests().is_empty());
    h.settle().await;
    assert_eq!(h.playing(), Some("song"));
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn a_goodbye_that_waited_for_a_lookup_that_found_nothing_goes_home() {
    let mut h = with_slow_lookups();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    h.sound_heard();
    assert!(h.teamspeak_requests().is_empty());
    h.settle().await;
    assert_eq!(
        h.teamspeak_requests(),
        [say("YouTube lookup failed"), GO_HOME]
    );
}

#[tokio::test]
async fn queue_clear_during_a_goodbye_waiting_for_a_lookup_goes_home_at_once() {
    let mut h = with_slow_lookups();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play song"), None);
    h.sound_heard();
    assert_eq!(h.send("!queue clear"), None);
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
    h.settle().await;
    assert!(h.is_idle());
}

#[tokio::test]
async fn songs_queued_before_the_goodbye_do_not_keep_the_bot_after_a_failed_lookup() {
    let mut h = with_slow_lookups();
    h.add(&["one", "two"]).await;
    h.run(&[alone()]);
    assert_eq!(h.queued(), ["two"]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    h.sound_heard();
    h.settle().await;
    assert_eq!(
        h.teamspeak_requests(),
        [say("YouTube lookup failed"), GO_HOME]
    );
}

#[tokio::test]
async fn next_during_a_goodbye_waiting_for_a_lookup_keeps_the_bot() {
    let mut h = with_slow_lookups();
    h.add(&["one", "two"]).await;
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    h.sound_heard();
    assert_eq!(h.send("!next"), None);
    assert_eq!(h.playing(), Some("two"));
    h.track_heard();
    h.settle().await;
    assert_eq!(h.teamspeak_requests(), [say("YouTube lookup failed")]);
}

#[tokio::test]
async fn a_move_during_a_goodbye_waiting_for_a_lookup_drops_the_goodbye() {
    let mut h = with_slow_lookups();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    h.sound_heard();
    h.run(&[Action::Moved { home: false }]);
    h.settle().await;
    assert_eq!(h.teamspeak_requests(), [say("YouTube lookup failed")]);
}

#[tokio::test]
async fn resume_during_a_goodbye_waiting_for_a_lookup_keeps_waiting() {
    let mut h = with_slow_lookups();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    h.sound_heard();
    assert_eq!(h.send("!resume").as_deref(), Some("the queue is empty"));
    assert!(h.teamspeak_requests().is_empty());
    h.settle().await;
    assert_eq!(
        h.teamspeak_requests(),
        [say("YouTube lookup failed"), GO_HOME]
    );
}

#[tokio::test]
async fn a_jump_during_a_goodbye_waiting_for_a_lookup_keeps_the_bot() {
    let mut h = with_slow_lookups();
    h.add(&["one", "two", "three"]).await;
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    h.sound_heard();
    assert_eq!(h.send("!queue jump 2"), None);
    assert_eq!(h.playing(), Some("three"));
    h.track_heard();
    h.settle().await;
    assert_eq!(h.teamspeak_requests(), [say("YouTube lookup failed")]);
}

#[tokio::test]
async fn a_song_found_after_a_failed_lookup_keeps_the_waiting_goodbye_from_going_home() {
    let mut h = with_slow_lookups();
    h.run(&[alone()]);
    h.teamspeak_requests();
    assert_eq!(h.send("!play fail"), None);
    assert_eq!(h.send("!play song"), None);
    h.sound_heard();
    h.settle().await;
    assert_eq!(h.playing(), Some("song"));
    assert_eq!(h.teamspeak_requests(), [say("YouTube lookup failed")]);
}

#[tokio::test]
async fn a_failure_is_told_before_the_song_that_starts_after_it() {
    let mut h = song_start(Event {
        message: text("now {song}"),
        ..Event::default()
    });
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    h.outbox();
    fs::remove_file(h.dir.path().join("b.mp3")).unwrap();
    assert_eq!(h.send("!next"), None);
    assert_eq!(
        h.outbox(),
        [
            (
                ReplyTo::Channel,
                "could not play b: no such file in the music directory".to_owned()
            ),
            (ReplyTo::Channel, "now c".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_goodbye_without_a_sound_waits_for_a_song_being_looked_up() {
    let mut h = with_slow_lookups_and_a_silent_goodbye();
    assert_eq!(h.send("!play song"), None);
    h.run(&[alone()]);
    assert_eq!(h.teamspeak_requests(), [say("bye")]);
    h.settle().await;
    assert_eq!(h.playing(), Some("song"));
    assert!(h.teamspeak_requests().is_empty());
}

#[tokio::test]
async fn a_goodbye_without_a_sound_goes_home_when_the_lookup_finds_nothing() {
    let mut h = with_slow_lookups_and_a_silent_goodbye();
    assert_eq!(h.send("!play fail"), None);
    h.run(&[alone()]);
    assert_eq!(h.teamspeak_requests(), [say("bye")]);
    h.settle().await;
    assert_eq!(
        h.teamspeak_requests(),
        [say("YouTube lookup failed"), GO_HOME]
    );
}

#[tokio::test]
async fn a_goodbye_without_a_sound_kept_by_a_lookup_during_music_fires_again_later() {
    let mut h = with_slow_lookups_and_a_silent_goodbye();
    h.channel(home_channel());
    h.channel(room_with_people(2));
    h.add(&["one"]).await;
    assert_eq!(h.send("!play two"), None);
    h.channel(CurrentChannel {
        id: 2,
        at_home: false,
        others: 0,
    });
    h.teamspeak_requests();
    let later = tokio::time::Instant::now() + Duration::from_secs(61);
    let actions = h.bot.events.tick(true, later);
    assert_eq!(actions, [alone()]);
    h.run(&actions);
    assert_eq!(h.teamspeak_requests(), [say("bye")]);
    h.settle().await;
    assert_eq!(h.playing(), Some("one"));
    assert_eq!(h.queued(), ["two"]);
    let again = tokio::time::Instant::now() + Duration::from_secs(61);
    assert_eq!(h.bot.events.tick(true, again), [alone()]);
}

#[tokio::test]
async fn queue_clear_during_a_goodbye_without_a_sound_goes_home_at_once() {
    let mut h = with_slow_lookups_and_a_silent_goodbye();
    assert_eq!(h.send("!play song"), None);
    h.run(&[alone()]);
    assert_eq!(h.teamspeak_requests(), [say("bye")]);
    assert_eq!(h.send("!queue clear"), None);
    assert_eq!(h.teamspeak_requests(), [GO_HOME]);
}
