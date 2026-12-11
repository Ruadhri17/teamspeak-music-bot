use std::{fs, path::Path, sync::Arc};

use secrecy::SecretString;
use tempfile::TempDir;
use tokio::sync::watch;

use super::bot;
use crate::{
    config::{BotNumber, Config, ConfigLocation},
    fleet::{Launcher, identity_file},
    secrets::{Proxy, Secret, TeamspeakSecrets},
};

fn fleet_files(bots: u8, own: &str) -> (TempDir, ConfigLocation) {
    let dir = tempfile::tempdir().unwrap();
    let location = ConfigLocation::new(dir.path().join("config.toml")).unwrap();
    fs::write(location.file_path(), format!("[fleet]\nbots = {bots}\n")).unwrap();
    fs::create_dir(dir.path().join("bots")).unwrap();
    fs::write(dir.path().join("bots/bot2.toml"), own).unwrap();
    (dir, location)
}

fn proxy() -> Proxy {
    let url = SecretString::from("socks5h://127.0.0.1:1080");
    Proxy::try_from(Secret::try_from(url).unwrap()).unwrap()
}

fn launcher(location: &ConfigLocation) -> anyhow::Result<Launcher> {
    let mut first = location.for_bot(BotNumber::FIRST).load().unwrap();
    first.sources.youtube.proxy = Some(proxy());
    let (fleet_config, _) = watch::channel(Arc::new(Config::default()));
    Launcher::new(first, location, TeamspeakSecrets::default(), fleet_config)
}

#[test]
fn every_bot_has_its_own_files_and_number_and_the_shared_link() {
    let (dir, location) = fleet_files(3, "[teamspeak]\nnickname = \"Second\"\n");
    let mut launcher = launcher(&location).unwrap();

    let plans: Vec<_> = (1..=3)
        .map(|number| launcher.plan(bot(number)).unwrap())
        .collect();

    let numbers: Vec<BotNumber> = plans.iter().map(|plan| plan.link.number).collect();
    assert_eq!(numbers, [bot(1), bot(2), bot(3)]);
    let nicknames: Vec<&str> = plans
        .iter()
        .map(|plan| plan.config.teamspeak.nickname.as_str())
        .collect();
    assert_eq!(nicknames, ["MusicBot", "Second", "MusicBot 3"]);
    for plan in &plans {
        assert_eq!(plan.config.sources.youtube.proxy, Some(proxy()));
        assert!(Arc::ptr_eq(&plan.link.writes, &plans[0].link.writes));
        assert!(Arc::ptr_eq(
            &plan.link.lookup_slots,
            &plans[0].link.lookup_slots
        ));
        assert!(plan.link.changes.same_channel(&plans[0].link.changes));
        assert!(plan.fleet_config.same_channel(&plans[0].fleet_config));
    }
    assert_eq!(
        plans[1].location.own_file(),
        Some(dir.path().join("bots/bot2.toml"))
    );
    assert_eq!(
        plans[2].identity,
        dir.path().join("state/bots/bot3/identity.toml")
    );
}

#[test]
fn a_bot_that_starts_again_reads_its_files_again() {
    let (dir, location) = fleet_files(2, "[teamspeak]\nnickname = \"Second\"\n");
    fs::write(location.file_path(), "[fleet]\nbots = 2\nready = 2\n").unwrap();
    let mut launcher = launcher(&location).unwrap();
    launcher.plan(bot(2)).unwrap();
    fs::write(
        dir.path().join("bots/bot2.toml"),
        "[teamspeak]\nnickname = \"Again\"\n",
    )
    .unwrap();

    let again = launcher.plan(bot(2)).unwrap();

    assert_eq!(again.config.teamspeak.nickname, "Again");
    assert_eq!(again.config.sources.youtube.proxy, Some(proxy()));
}

#[test]
fn a_new_bot_reads_its_files() {
    let (_dir, location) = fleet_files(1, "[teamspeak]\nnickname = \"Second\"\n");
    let mut launcher = launcher(&location).unwrap();

    let second = launcher.plan(bot(2)).unwrap();

    assert_eq!(second.config.teamspeak.nickname, "Second");
    assert_eq!(second.link.number, bot(2));
}

#[test]
fn a_broken_file_of_a_later_bot_stops_the_fleet_before_it_connects() {
    let (_dir, location) = fleet_files(2, "[teamspeak]\nnickname = 5\n");

    let err = launcher(&location).err().unwrap();

    assert!(
        format!("{err:#}").starts_with("bot2 did not start: "),
        "{err:#}"
    );
}

#[test]
fn the_first_bot_keeps_its_identity_and_the_others_get_their_own() {
    let mut config = Config::default();
    config.paths.state_dir = "/state".into();
    config.teamspeak.identity_file = "id.toml".into();

    assert_eq!(identity_file(&config, bot(1)), Path::new("/state/id.toml"));
    assert_eq!(
        identity_file(&config, bot(3)),
        Path::new("/state/bots/bot3/identity.toml")
    );
}

#[test]
fn a_parked_bot_reads_its_files_again_when_it_joins() {
    let (dir, location) = fleet_files(3, "[teamspeak]\nnickname = \"Second\"\n");
    fs::write(location.file_path(), "[fleet]\nbots = 3\nready = 2\n").unwrap();
    fs::write(
        dir.path().join("bots/bot3.toml"),
        "[teamspeak]\nnickname = \"Third\"\n",
    )
    .unwrap();
    let mut launcher = launcher(&location).unwrap();
    for (number, nickname) in [("bot2", "Again"), ("bot3", "Later")] {
        fs::write(
            dir.path().join(format!("bots/{number}.toml")),
            format!("[teamspeak]\nnickname = \"{nickname}\"\n"),
        )
        .unwrap();
    }

    let second = launcher.plan(bot(2)).unwrap();
    let third = launcher.plan(bot(3)).unwrap();

    assert_eq!(second.config.teamspeak.nickname, "Second");
    assert_eq!(third.config.teamspeak.nickname, "Later");
}
