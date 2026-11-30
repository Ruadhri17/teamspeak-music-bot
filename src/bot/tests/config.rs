use std::fs;

use super::harness::{Harness, author, reply};
use crate::{
    config::{Config, Sound},
    events::Trigger,
    permissions::Role,
    teamspeak::ReplyTo,
};

fn admin(h: &mut Harness, text: &str) -> Option<String> {
    h.send_as(ReplyTo::Client(1), &author(1, Role::Admin, true), text)
}

fn running(h: &Harness) -> Config {
    Config::clone(&h.config.borrow())
}

fn write(h: &Harness, edit: impl FnOnce(&mut Config)) {
    let mut config = running(h);
    edit(&mut config);
    fs::write(
        h.dir.path().join("config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn get_shows_a_key_of_the_running_config() {
    let mut h = Harness::new();
    assert_eq!(
        admin(&mut h, "!bot config get queue.show_page_size"),
        reply("queue.show_page_size = 15")
    );
    assert_eq!(
        admin(&mut h, "!bot config get teamspeak.home_channel"),
        reply("teamspeak.home_channel is not set")
    );
    assert_eq!(
        admin(&mut h, "!bot config get queue"),
        reply("queue is a section, see !bot config list queue")
    );
    assert_eq!(
        admin(&mut h, "!bot config get queue.colour"),
        reply("there is no key queue.colour")
    );
}

#[tokio::test]
async fn list_shows_a_section() {
    let mut h = Harness::new();
    let top = admin(&mut h, "!bot config list").unwrap();
    assert!(top.contains("\\[teamspeak\\]"), "{top}");
    let queue = admin(&mut h, "!bot config list queue").unwrap();
    assert_eq!(queue, "show_page_size = 15");
    assert_eq!(
        admin(&mut h, "!bot config list queue.show_page_size"),
        reply("queue.show_page_size is a key, see !bot config get queue.show_page_size")
    );
    assert_eq!(
        admin(&mut h, "!bot config list nothing"),
        reply("there is no section nothing")
    );
}

#[tokio::test]
async fn an_unchanged_file_changes_nothing() {
    let mut h = Harness::new();
    assert_eq!(
        admin(&mut h, "!bot config reload"),
        reply("config reloaded, nothing changed")
    );
}

#[tokio::test]
async fn a_reload_applies_the_live_keys_at_once() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3", "c.mp3"]).await;
    write(&h, |config| {
        config.queue.show_page_size = 1.try_into().unwrap();
        config.audio.max_volume = 60.try_into().unwrap();
    });
    assert_eq!(
        admin(&mut h, "!bot config reload"),
        reply("config reloaded, applied: audio.max_volume, queue.show_page_size")
    );
    assert_eq!(running(&h).queue.show_page_size.get(), 1);
    let page = h.send("!queue show").unwrap();
    assert!(page.contains("page 1/2"), "{page}");
    let refused = h.send("!bot volume 70").unwrap();
    assert!(refused.contains("60"), "{refused}");
}

#[tokio::test]
async fn a_reload_keeps_the_keys_that_need_a_restart() {
    let mut h = Harness::new();
    write(&h, |config| {
        config.sources.max_parallel_lookups = 9.try_into().unwrap();
        config.teamspeak.nickname = "Other".into();
    });
    assert_eq!(
        admin(&mut h, "!bot config reload"),
        reply(
            "config reloaded, applied: teamspeak.nickname, after a restart: \
             sources.max_parallel_lookups"
        )
    );
    let config = running(&h);
    assert_eq!(config.teamspeak.nickname, "Other");
    assert_eq!(config.sources.max_parallel_lookups.get(), 2);
}

#[tokio::test]
async fn a_broken_file_keeps_the_running_config() {
    let mut h = Harness::new();
    let before = running(&h);
    fs::write(
        h.dir.path().join("config.toml"),
        "[queue]\nshow_page_size = 0\n",
    )
    .unwrap();
    let answer = admin(&mut h, "!bot config reload").unwrap();
    assert!(
        answer.starts_with("the config was not reloaded, the bot keeps the running one: "),
        "{answer}"
    );
    assert_eq!(running(&h), before);
}

#[tokio::test]
async fn a_new_sound_is_ready_after_a_reload() {
    let mut h = Harness::new();
    assert!(!h.bot.sounds.contains_key(&Trigger::Party));
    let hi = h.dir.path().join("hi.wav");
    write(&h, |config| {
        config.events.on_party.sound = Some(Sound::File(hi))
    });
    assert_eq!(
        admin(&mut h, "!bot config reload"),
        reply("config reloaded, applied: events.on_party.sound")
    );
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "hi.wav");
}

#[tokio::test]
async fn set_is_not_supported_yet() {
    let mut h = Harness::new();
    assert_eq!(
        admin(&mut h, "!bot config set queue.show_page_size 5"),
        reply(
            "!bot config set is not supported yet, edit the config file and use !bot config \
             reload"
        )
    );
}

#[tokio::test]
async fn config_works_only_in_a_private_message() {
    let mut h = Harness::new();
    let admin = author(1, Role::Admin, true);
    for text in [
        "!bot config list",
        "!bot config get queue.max_len",
        "!bot config reload",
    ] {
        assert_eq!(
            h.send_as(ReplyTo::Channel, &admin, text),
            reply("send !bot config to me in a private message"),
            "{text}"
        );
    }
}
