use std::{
    fs,
    num::{NonZeroU8, NonZeroUsize},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use secrecy::SecretString;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use url::Url;

use super::harness::{Harness, author, reply};
use crate::{
    config::{BotNumber, Config, Sound, SourceKind},
    events::Trigger,
    permissions::Role,
    secrets::{Proxy, Secret},
    sources::{Location, TrackRef},
    teamspeak::{Author, ReplyTo, TeamspeakRequest},
};

fn admin(h: &mut Harness, text: &str) -> Option<String> {
    h.send_as(ReplyTo::Client(1), &author(1, Role::Admin, true), text)
}

async fn reload(h: &mut Harness) -> String {
    answer(h, "!config reload").await
}

async fn set(h: &mut Harness, args: &str) -> String {
    answer(h, &format!("!config set {args}")).await
}

async fn answer(h: &mut Harness, text: &str) -> String {
    assert_eq!(admin(h, text), None);
    h.settle_reloads().await;
    let mut sent = h.outbox();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (to, text) = sent.remove(0);
    assert_eq!(to, ReplyTo::Client(1));
    text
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
        admin(&mut h, "!config get queue.show_page_size"),
        reply("queue.show_page_size = 15")
    );
    assert_eq!(
        admin(&mut h, "!config get teamspeak.home_channel"),
        reply("teamspeak.home_channel is not set")
    );
    assert_eq!(
        admin(&mut h, "!config get queue"),
        reply("queue is a section, see !config list queue")
    );
    assert_eq!(
        admin(&mut h, "!config get queue.colour"),
        reply("there is no key queue.colour")
    );
}

#[tokio::test]
async fn list_shows_a_section() {
    let mut h = Harness::new();
    let top = admin(&mut h, "!config list").unwrap();
    assert!(top.contains("\\[teamspeak\\]"), "{top}");
    let queue = admin(&mut h, "!config list queue").unwrap();
    assert_eq!(queue, "show_page_size = 15");
    assert_eq!(
        admin(&mut h, "!config list queue.show_page_size"),
        reply("queue.show_page_size is a key, see !config get queue.show_page_size")
    );
    assert_eq!(
        admin(&mut h, "!config list nothing"),
        reply("there is no section nothing")
    );
}

#[tokio::test]
async fn an_unchanged_file_changes_nothing() {
    let mut h = Harness::new();
    assert_eq!(
        Some(reload(&mut h).await),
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
        Some(reload(&mut h).await),
        reply("config reloaded, applied: audio.max_volume, queue.show_page_size")
    );
    assert_eq!(running(&h).queue.show_page_size.get(), 1);
    let page = h.send("!queue").unwrap();
    assert!(page.contains("page 1/2"), "{page}");
    let refused = h.send("!volume 70").unwrap();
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
        Some(reload(&mut h).await),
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
    let answer = reload(&mut h).await;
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
        Some(reload(&mut h).await),
        reply("config reloaded, applied: events.on_party.sound")
    );
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "hi.wav");
}

fn program(h: &Harness, name: &str, body: &str) -> PathBuf {
    crate::test_util::script(h.dir.path(), name, body)
}

fn file(h: &Harness) -> String {
    fs::read_to_string(h.dir.path().join("config.toml")).unwrap()
}

#[tokio::test]
async fn a_set_nickname_with_id_runs_with_the_number_and_is_saved_as_written() {
    let mut h = Harness::new();

    assert_eq!(
        set(&mut h, "teamspeak.nickname Music{id} {{live}}").await,
        "teamspeak.nickname set, applied: teamspeak.nickname"
    );
    assert_eq!(running(&h).teamspeak.nickname, "Music1 {live}");
    assert!(
        file(&h).contains("nickname = \"Music{id} {{live}}\""),
        "{}",
        file(&h)
    );
    assert_eq!(
        admin(&mut h, "!config get teamspeak.nickname"),
        reply("teamspeak.nickname = \"Music1 {live}\"")
    );
    assert_eq!(
        set(&mut h, "teamspeak.nickname Music{id} {{live}}").await,
        "teamspeak.nickname set, nothing changed"
    );
    set(&mut h, "events.on_connect.message bot {id}").await;
    assert_eq!(
        admin(&mut h, "!config get events.on_connect.message"),
        reply("events.on_connect.message = \"bot {id}\"")
    );
}

#[tokio::test]
async fn a_set_of_a_key_the_bot_does_not_use_yet_says_so() {
    let mut h = Harness::new();
    assert_eq!(
        set(&mut h, "audio.pause_release_after 1m").await,
        "audio.pause_release_after set, not used yet: audio.pause_release_after"
    );
    assert_eq!(
        running(&h).audio.pause_release_after,
        Duration::from_secs(60)
    );
    assert!(
        file(&h).contains("pause_release_after = \"1m\""),
        "{}",
        file(&h)
    );
}

#[tokio::test]
async fn a_set_is_applied_and_saved() {
    let mut h = Harness::new();
    assert_eq!(
        set(&mut h, "queue.show_page_size 1").await,
        "queue.show_page_size set, applied: queue.show_page_size"
    );
    assert_eq!(running(&h).queue.show_page_size.get(), 1);
    assert!(file(&h).contains("show_page_size = 1\n"), "{}", file(&h));
    assert_eq!(
        set(&mut h, "teamspeak.nickname Music Bot").await,
        "teamspeak.nickname set, applied: teamspeak.nickname"
    );
    assert_eq!(running(&h).teamspeak.nickname, "Music Bot");
    assert_eq!(
        set(&mut h, "queue.show_page_size 1").await,
        "queue.show_page_size set, nothing changed"
    );
}

fn fleet_of_two() -> (Harness, PathBuf) {
    let h = Harness::with_config(|config| config.fleet.bots = NonZeroU8::new(2).unwrap());
    let bots = h.dir.path().join("bots");
    fs::create_dir(&bots).unwrap();
    fs::write(
        bots.join("bot2.toml"),
        "[teamspeak]\nnickname = \"Second\"\n",
    )
    .unwrap();
    (h, bots)
}

#[tokio::test]
async fn a_set_of_a_key_of_a_bot_in_a_fleet_is_for_this_bot() {
    let (mut h, bots) = fleet_of_two();
    assert_eq!(
        set(&mut h, "teamspeak.nickname First").await,
        "teamspeak.nickname set for bot1, applied: teamspeak.nickname"
    );
    assert_eq!(
        fs::read_to_string(bots.join("bot1.toml")).unwrap(),
        "[teamspeak]\nnickname = \"First\"\n"
    );
    assert_eq!(
        set(&mut h, "--all teamspeak.nickname Music").await,
        "teamspeak.nickname set for all bots, bot1, bot2 keep their own value, nothing changed"
    );
    assert_eq!(running(&h).teamspeak.nickname, "First");
}

#[tokio::test]
async fn a_set_for_all_bots_names_the_one_bot_that_keeps_its_own() {
    let (mut h, _bots) = fleet_of_two();
    assert_eq!(
        set(&mut h, "--all teamspeak.nickname Music").await,
        "teamspeak.nickname set for all bots, bot2 keeps its own value, applied: teamspeak.nickname"
    );
    assert_eq!(running(&h).teamspeak.nickname, "Music");
}

#[tokio::test]
async fn a_set_of_a_shared_key_in_a_fleet_is_for_all_bots() {
    let (mut h, _bots) = fleet_of_two();
    assert_eq!(
        set(&mut h, "queue.show_page_size 3").await,
        "queue.show_page_size set for bot1, applied: queue.show_page_size"
    );
    assert_eq!(
        set(&mut h, "audio.bitrate 64").await,
        "audio.bitrate set for all bots, applied: audio.bitrate"
    );
}

#[tokio::test]
async fn a_set_of_a_restart_key_waits_for_the_restart() {
    let mut h = Harness::new();
    assert_eq!(
        set(&mut h, "sources.max_parallel_lookups 9").await,
        "sources.max_parallel_lookups set, after a restart: sources.max_parallel_lookups"
    );
    assert_eq!(running(&h).sources.max_parallel_lookups.get(), 2);
    assert!(
        file(&h).contains("max_parallel_lookups = 9\n"),
        "{}",
        file(&h)
    );
}

#[tokio::test]
async fn a_set_that_cannot_be_saved_runs_until_a_restart() {
    let mut h = Harness::new();
    let dir = h.dir.path().to_path_buf();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    let live = set(&mut h, "queue.show_page_size 1").await;
    let live_config = running(&h);
    let restart = set(&mut h, "sources.max_parallel_lookups 9").await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        live.starts_with(
            "queue.show_page_size set, applied: queue.show_page_size, the file was not saved, \
             a restart or a reload undoes it: cannot write "
        ),
        "{live}"
    );
    assert_eq!(live_config.queue.show_page_size.get(), 1);
    assert!(
        restart.starts_with(
            "sources.max_parallel_lookups set, applied: queue.show_page_size, not applied: \
             sources.max_parallel_lookups, the file was not saved"
        ),
        "{restart}"
    );
    let config = running(&h);
    assert_eq!(config.queue.show_page_size.get(), 15);
    assert_eq!(config.sources.max_parallel_lookups.get(), 2);
    assert!(!file(&h).contains("show_page_size = 1\n"), "{}", file(&h));
}

#[tokio::test]
async fn a_set_that_breaks_the_config_changes_nothing() {
    let mut h = Harness::new();
    let before = (running(&h), file(&h));
    let refused = set(&mut h, "queue.show_page_size 0").await;
    assert!(
        refused.starts_with("queue.show_page_size was not set: "),
        "{refused}"
    );
    assert_eq!(
        set(&mut h, "paths.ffmpeg_path /bin/sh").await,
        "paths.ffmpeg_path was not set: paths.ffmpeg_path names a file or a program, change it \
         in the config file and use !config reload"
    );
    assert_eq!(
        set(&mut h, "queue.colour red").await,
        "queue.colour was not set: there is no key queue.colour"
    );
    assert_eq!(
        set(&mut h, "queue 5").await,
        "queue was not set: queue is a section, set one of its keys"
    );
    assert_eq!((running(&h), file(&h)), before);
}

#[tokio::test]
async fn one_change_of_the_config_at_a_time() {
    let mut h = Harness::new();
    assert_eq!(admin(&mut h, "!config set queue.show_page_size 1"), None);
    for text in ["!config set queue.show_page_size 2", "!config reload"] {
        assert_eq!(
            admin(&mut h, text),
            reply("the config file is being read, try again in a moment"),
            "{text}"
        );
    }
    h.settle_reloads().await;
    assert_eq!(running(&h).queue.show_page_size.get(), 1);
}

#[tokio::test]
async fn config_works_only_in_a_private_message() {
    let mut h = Harness::new();
    let admin = author(1, Role::Admin, true);
    for text in [
        "!config list",
        "!config get queue.max_len",
        "!config set queue.show_page_size 5",
        "!config reload",
    ] {
        assert_eq!(
            h.send_as(ReplyTo::Channel, &admin, text),
            reply("send !config to me in a private message"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn a_sound_found_before_a_reload_does_not_come_back() {
    let mut h = Harness::new();
    let old = TrackRef {
        location: Location::File(h.dir.path().join("bye.wav")),
        title: "old".into(),
        artist: None,
        duration: None,
        picture: None,
    };
    h.bot
        .sound_lookups
        .spawn(async move { (Trigger::Party, Ok(old)) });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let hi = h.dir.path().join("hi.wav");
    write(&h, |config| {
        config.events.on_party.sound = Some(Sound::File(hi))
    });
    reload(&mut h).await;
    h.settle_sounds().await;
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "hi.wav");
}

#[tokio::test]
async fn a_missing_cookie_file_is_not_taken() {
    let mut h = Harness::new();
    let before = running(&h);
    let missing = h.dir.path().join("no-cookies.txt");
    write(&h, |config| {
        config.sources.youtube.cookies_file = Some(missing)
    });
    let answer = reload(&mut h).await;
    assert!(
        answer.starts_with("the config was not reloaded, the bot keeps the running one: "),
        "{answer}"
    );
    assert!(answer.contains("cookies_file"), "{answer}");
    assert_eq!(running(&h), before);
}

#[tokio::test]
async fn a_missing_avatar_is_not_taken() {
    let mut h = Harness::new();
    let before = running(&h);
    let missing = h.dir.path().join("no-avatar.png");
    write(&h, |config| config.teamspeak.avatar = Some(missing));
    let answer = reload(&mut h).await;
    assert!(
        answer.starts_with("the config was not reloaded, the bot keeps the running one: "),
        "{answer}"
    );
    assert!(answer.contains("teamspeak.avatar"), "{answer}");
    assert_eq!(running(&h), before);
}

fn draw(path: &Path, source: &str) {
    let status = std::process::Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", source])
        .args(["-frames:v", "1"])
        .arg(path)
        .status()
        .expect("ffmpeg is installed");
    assert!(status.success());
}

fn with_avatar() -> (Harness, PathBuf) {
    let mut h = Harness::with_config_in(|config, dir| {
        config.teamspeak.avatar = Some(dir.join("avatar.png"));
    });
    let path = h.dir.path().join("avatar.png");
    draw(&path, "testsrc=size=64x64");
    h.teamspeak_requests();
    (h, path)
}

async fn reload_requests(h: &mut Harness) -> Vec<TeamspeakRequest> {
    assert_eq!(admin(h, "!config reload"), None);
    h.settle_reloads().await;
    h.teamspeak_requests()
}

fn reloaded(answer: &str) -> TeamspeakRequest {
    TeamspeakRequest::SendMessage {
        to: ReplyTo::Client(1),
        text: answer.to_owned(),
    }
}

#[tokio::test]
async fn a_reload_makes_the_avatar_again_even_with_nothing_changed() {
    let (mut h, path) = with_avatar();
    write(&h, |_| {});
    let Ok([TeamspeakRequest::SetAvatar(Some(first)), answer]) =
        <[_; 2]>::try_from(reload_requests(&mut h).await)
    else {
        panic!("no avatar sent");
    };
    assert_eq!(answer, reloaded("config reloaded, nothing changed"));

    draw(&path, "testsrc2=size=64x64");
    let Ok([TeamspeakRequest::SetAvatar(Some(second)), _]) =
        <[_; 2]>::try_from(reload_requests(&mut h).await)
    else {
        panic!("no avatar sent");
    };
    assert_ne!(first, second);
}

#[tokio::test]
async fn a_reload_that_removes_the_avatar_clears_it() {
    let (mut h, _) = with_avatar();
    write(&h, |config| config.teamspeak.avatar = None);
    let requests = reload_requests(&mut h).await;
    assert_eq!(
        requests.first(),
        Some(&TeamspeakRequest::SetAvatar(None)),
        "{requests:?}"
    );
    assert_eq!(running(&h).teamspeak.avatar, None);
}

#[tokio::test]
async fn an_avatar_that_is_no_image_is_not_taken() {
    let (mut h, path) = with_avatar();
    let before = running(&h);
    fs::write(&path, b"not an image").unwrap();
    write(&h, |config| config.queue.max_len = NonZeroUsize::new(3));
    let answer = reload(&mut h).await;
    assert!(
        answer.starts_with(
            "the config was not reloaded, the bot keeps the running one: teamspeak.avatar: \
             ffmpeg could not read the image"
        ),
        "{answer}"
    );
    assert_eq!(running(&h), before);
}

#[tokio::test]
async fn a_reload_without_an_avatar_sends_none() {
    let mut h = Harness::new();
    write(&h, |_| {});
    assert_eq!(
        reload_requests(&mut h).await,
        [reloaded("config reloaded, nothing changed")]
    );
}

#[tokio::test]
async fn a_program_that_does_not_start_is_not_taken() {
    let mut h = Harness::new();
    let before = running(&h);
    let missing = h.dir.path().join("other-yt-dlp");
    write(&h, |config| config.paths.yt_dlp_path = missing);
    let answer = reload(&mut h).await;
    assert!(
        answer.starts_with("the config was not reloaded, the bot keeps the running one: "),
        "{answer}"
    );
    assert_eq!(running(&h), before);
}

#[tokio::test]
async fn a_changed_sound_leaves_the_others_ready() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let mut h = Harness::with_config_in(|config, dir| {
        config.events.on_connect.sound = Some(Sound::File(dir.join("bye.wav")));
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let party = h.bot.sound_tasks[&Trigger::Party].id();
    let hi = h.dir.path().join("hi.wav");
    write(&h, |config| {
        config.events.on_connect.sound = Some(Sound::File(hi))
    });
    assert_eq!(
        Some(reload(&mut h).await),
        reply("config reloaded, applied: events.on_connect.sound")
    );
    assert_eq!(h.bot.sounds[&Trigger::Connect].title, "hi.wav");
    assert_eq!(h.bot.sound_tasks[&Trigger::Party].id(), party);
}

#[tokio::test]
async fn a_lookup_in_progress_stays_when_settings_it_does_not_use_change() {
    let link = Url::parse("https://soundcloud.com/eldjkb/get-lucky").unwrap();
    let mut h = Harness::with_config(|config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let party = h.bot.sound_tasks[&Trigger::Party].id();
    write(&h, |config| {
        config.sources.max_playlist_len = 7.try_into().unwrap();
        config.sources.default = SourceKind::Local;
        let client = config.sources.youtube.player_clients[0].clone();
        config.sources.youtube.player_clients.push(client);
    });
    reload(&mut h).await;
    assert_eq!(h.bot.sound_tasks[&Trigger::Party].id(), party);
}

#[tokio::test]
async fn a_youtube_lookup_in_progress_starts_again_with_new_clients() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let mut h = Harness::with_config(|config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let party = h.bot.sound_tasks[&Trigger::Party].id();
    write(&h, |config| {
        let client = config.sources.youtube.player_clients[0].clone();
        config.sources.youtube.player_clients.push(client);
    });
    reload(&mut h).await;
    assert_ne!(h.bot.sound_tasks[&Trigger::Party].id(), party);
}

#[tokio::test]
async fn a_lookup_in_progress_starts_again_with_a_new_yt_dlp() {
    lookup_starts_again_with_a_new_yt_dlp("https://soundcloud.com/eldjkb/get-lucky").await;
}

#[tokio::test]
async fn a_youtube_lookup_in_progress_starts_again_with_a_new_yt_dlp() {
    lookup_starts_again_with_a_new_yt_dlp("https://www.youtube.com/watch?v=5NV6Rdv1a3I").await;
}

async fn lookup_starts_again_with_a_new_yt_dlp(link: &str) {
    let link = Url::parse(link).unwrap();
    let mut h = Harness::with_config(|config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let party = h.bot.sound_tasks[&Trigger::Party].id();
    let script = program(&h, "other-yt-dlp", "exit 0");
    write(&h, |config| config.paths.yt_dlp_path = script);
    reload(&mut h).await;
    assert_ne!(h.bot.sound_tasks[&Trigger::Party].id(), party);
}

#[tokio::test]
async fn a_replaced_link_stops_its_lookup() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let mut h = Harness::with_config(|config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let earlier = h.bot.sound_tasks[&Trigger::Party].clone();
    let other = Url::parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
    write(&h, |config| {
        config.events.on_party.sound = Some(Sound::Link(other))
    });
    reload(&mut h).await;
    assert_ne!(h.bot.sound_tasks[&Trigger::Party].id(), earlier.id());
    h.settle_sounds().await;
    assert!(earlier.is_finished());
    assert!(!h.bot.sounds.contains_key(&Trigger::Party));
}

const SLEEPS_ON_THE_FIRST_LINK: &str = r#"
for arg; do target=$arg; done
case $target in
    *5NV6Rdv1a3I*) echo $$ > "$(dirname "$0")/pid"; exec sleep 30 ;;
esac
exit 1
"#;

fn alive(pid: &str) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .unwrap()
            .trim_start()
            .starts_with('Z')
    })
}

#[tokio::test]
async fn a_replaced_link_stops_its_yt_dlp_at_once() {
    crate::sources::use_real_yt_dlp_timeouts();
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let mut h = Harness::with_yt_dlp_and(SLEEPS_ON_THE_FIRST_LINK, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let pid_file = running(&h).paths.yt_dlp_path.with_file_name("pid");
    let started = Instant::now();
    let pid = loop {
        match fs::read_to_string(&pid_file) {
            Ok(pid) if pid.ends_with('\n') => break pid.trim().to_owned(),
            _ if started.elapsed() > Duration::from_secs(10) => panic!("yt-dlp did not start"),
            _ => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    assert!(alive(&pid));
    let other = Url::parse("https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
    write(&h, |config| {
        config.events.on_party.sound = Some(Sound::Link(other))
    });
    reload(&mut h).await;
    let joined = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(joined) = h.bot.sound_lookups.join_next_with_id().await {
            h.bot.sound_found(joined);
        }
    })
    .await;
    assert!(joined.is_ok(), "the earlier lookup still runs");
    let stopped = Instant::now();
    while alive(&pid) && stopped.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!alive(&pid));
}

#[tokio::test]
async fn a_program_that_hangs_neither_blocks_the_bot_nor_is_taken() {
    let mut h = Harness::new();
    let before = running(&h);
    let script = program(&h, "hangs", "exec sleep 30");
    write(&h, |config| config.paths.yt_dlp_path = script);
    assert_eq!(admin(&mut h, "!config reload"), None);
    assert_eq!(h.send("!ping"), reply("pong"));
    h.settle_reloads().await;
    let answer = h.outbox().remove(0).1;
    assert!(answer.contains("did not answer"), "{answer}");
    assert_eq!(running(&h), before);
}

#[tokio::test]
async fn a_program_that_fails_is_not_taken() {
    let mut h = Harness::new();
    let before = running(&h);
    let script = program(&h, "fails", "exit 3");
    write(&h, |config| config.paths.yt_dlp_path = script);
    let answer = reload(&mut h).await;
    assert!(answer.contains("exited with exit status: 3"), "{answer}");
    assert_eq!(running(&h), before);
}

#[tokio::test]
async fn a_reloaded_queue_limit_applies_to_the_next_play() {
    let mut h = Harness::new();
    h.add(&["a.mp3", "b.mp3"]).await;
    write(&h, |config| config.queue.max_len = NonZeroUsize::new(1));
    assert_eq!(
        reload(&mut h).await,
        "config reloaded, applied: queue.max_len"
    );
    assert_eq!(h.send("!play c.mp3"), reply("the queue is full (1 songs)"));
}

#[tokio::test]
async fn the_proxy_stays_after_a_reload() {
    let url = SecretString::from("socks5h://127.0.0.1:1080");
    let proxy = Proxy::try_from(Secret::try_from(url).unwrap()).unwrap();
    let mut h = Harness::with_config(|config| config.sources.youtube.proxy = Some(proxy.clone()));
    write(&h, |config| {
        config.queue.show_page_size = 5.try_into().unwrap();
        config.sources.max_parallel_lookups = 7.try_into().unwrap();
    });
    assert_eq!(
        Some(reload(&mut h).await),
        reply(
            "config reloaded, applied: queue.show_page_size, after a restart: \
             sources.max_parallel_lookups"
        )
    );
    assert_eq!(running(&h).sources.youtube.proxy, Some(proxy));
}

const LIVE: &str = r#"printf '{"title": "x (live)", "description": "Chill beats", "uploader": "SomeChannel", "is_live": true, "duration": null}'"#;

#[tokio::test]
async fn a_live_channel_is_no_event_sound() {
    let link = Url::parse("https://www.twitch.tv/somechannel").unwrap();
    let mut h = Harness::with_yt_dlp_and(LIVE, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    h.settle_sounds().await;
    assert!(!h.bot.sounds.contains_key(&Trigger::Party));
}

#[tokio::test]
async fn a_radio_is_no_event_sound_and_is_never_fetched() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    crate::sources::radio::TEST_PORTS.lock().unwrap().push(port);
    let link = Url::parse(&format!("http://127.0.0.1:{port}/live")).unwrap();
    let mut h = Harness::with_config(|config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    h.settle_sounds().await;
    assert!(!h.bot.sounds.contains_key(&Trigger::Party));
    let accepted =
        tokio::time::timeout(std::time::Duration::from_millis(100), listener.accept()).await;
    assert!(accepted.is_err());
}

#[test]
fn radio_is_never_a_default_source() {
    let err = toml::from_str::<Config>("[sources]\ndefault = \"radio\"\n")
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown variant `radio`"), "{err}");
}

#[tokio::test]
async fn a_twitch_video_can_be_an_event_sound() {
    let link = Url::parse("https://www.twitch.tv/videos/123").unwrap();
    let script = r#"printf '{"title": "Intro", "description": null, "uploader": "SomeChannel", "is_live": false, "duration": 5}'"#;
    let mut h = Harness::with_yt_dlp_and(script, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    h.settle_sounds().await;
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "Intro");
}

#[test]
fn twitch_is_never_a_default_source() {
    let read =
        |source: &str| toml::from_str::<Config>(&format!("[sources]\ndefault = \"{source}\"\n"));
    assert!(read("youtube").is_ok());
    let err = read("twitch").unwrap_err().to_string();
    assert!(err.contains("unknown variant `twitch`"), "{err}");
}

#[tokio::test]
async fn a_twitch_lookup_in_progress_starts_again_with_a_new_yt_dlp() {
    lookup_starts_again_with_a_new_yt_dlp("https://www.twitch.tv/somechannel").await;
}

fn second() -> BotNumber {
    NonZeroU8::new(2).unwrap().into()
}

#[tokio::test]
async fn a_change_of_the_config_file_is_read_by_the_other_bots() {
    let mut h = Harness::new();
    let mut changes = h.link.changes.subscribe();
    set(&mut h, "queue.show_page_size 1").await;
    assert_eq!(changes.try_recv(), Ok(BotNumber::FIRST));
    reload(&mut h).await;
    assert_eq!(changes.try_recv(), Ok(BotNumber::FIRST));
    set(&mut h, "queue.show_page_size 0").await;
    assert_eq!(changes.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn a_change_of_the_file_of_a_bot_is_its_own() {
    let (mut h, _bots) = fleet_of_two();
    let mut changes = h.link.changes.subscribe();
    set(&mut h, "teamspeak.nickname First").await;
    assert_eq!(changes.try_recv(), Err(TryRecvError::Empty));
    set(&mut h, "audio.bitrate 64").await;
    assert_eq!(changes.try_recv(), Ok(BotNumber::FIRST));
}

#[tokio::test]
async fn a_bot_reads_the_config_file_another_bot_changed_and_tells_no_one() {
    let mut h = Harness::new();
    let mut changes = h.link.changes.subscribe();
    write(&h, |config| {
        config.queue.show_page_size = NonZeroUsize::new(3).unwrap()
    });
    h.bot.fleet_changed(Ok(second()));
    h.settle_reloads().await;
    assert_eq!(running(&h).queue.show_page_size.get(), 3);
    assert!(h.outbox().is_empty());
    assert_eq!(changes.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn a_bot_reads_the_config_file_after_it_missed_changes() {
    let mut h = Harness::new();
    write(&h, |config| {
        config.queue.show_page_size = NonZeroUsize::new(3).unwrap()
    });
    h.bot.fleet_changed(Err(RecvError::Lagged(2)));
    h.settle_reloads().await;
    assert_eq!(running(&h).queue.show_page_size.get(), 3);
}

#[tokio::test]
async fn a_bot_does_not_read_again_its_own_change() {
    let mut h = Harness::new();
    h.bot.fleet_changed(Ok(BotNumber::FIRST));
    assert!(!h.bot.config_busy());
}

#[tokio::test]
async fn one_set_at_a_time_in_the_fleet() {
    let mut h = Harness::new();
    let other = h.link.writes.clone().try_lock_owned().unwrap();
    assert_eq!(
        admin(&mut h, "!config set queue.show_page_size 1"),
        reply("the config file is being read, try again in a moment")
    );
    assert!(!h.bot.config_busy());
    drop(other);
    assert_eq!(admin(&mut h, "!config set queue.show_page_size 1"), None);
    assert!(h.link.writes.try_lock().is_err());
    h.settle_reloads().await;
    assert!(h.link.writes.try_lock().is_ok());
    assert_eq!(running(&h).queue.show_page_size.get(), 1);
}

#[tokio::test]
async fn only_admins_of_the_config_file_set_a_key_for_all_bots() {
    let (mut h, _bots) = fleet_of_two();
    let bot_admin = Author {
        fleet_admin: false,
        ..author(1, Role::Admin, true)
    };
    let as_bot_admin =
        |h: &mut Harness, text: &str| h.send_as(ReplyTo::Client(1), &bot_admin, text);
    assert_eq!(
        as_bot_admin(&mut h, "!config set audio.bitrate 64"),
        reply(
            "only admins of admin_groups in config.toml can set audio.bitrate, it is the same \
             for all bots"
        )
    );
    assert_eq!(
        as_bot_admin(&mut h, "!config set --all queue.show_page_size 3"),
        reply("only admins of admin_groups in config.toml can set a key for all bots")
    );
    assert_eq!(
        as_bot_admin(&mut h, "!config set queue.no_such_key 1"),
        None
    );
    h.settle_reloads().await;
    assert_eq!(
        h.outbox(),
        [(
            ReplyTo::Client(1),
            "queue.no_such_key was not set: there is no key queue.no_such_key".to_owned()
        )]
    );
    assert_eq!(
        as_bot_admin(&mut h, "!config set queue.show_page_size 3"),
        None
    );
    h.settle_reloads().await;
    assert_eq!(running(&h).queue.show_page_size.get(), 3);
}

#[tokio::test]
async fn a_set_for_all_bots_that_cannot_be_saved_reaches_only_this_bot() {
    let (mut h, _bots) = fleet_of_two();
    let mut changes = h.link.changes.subscribe();
    let dir = h.dir.path().to_path_buf();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    let answer = set(&mut h, "audio.bitrate 64").await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        answer.starts_with(
            "audio.bitrate set for bot1, applied: audio.bitrate, the file was not saved"
        ),
        "{answer}"
    );
    assert_eq!(changes.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn a_bot_reads_the_config_file_once_for_the_changes_waiting() {
    let mut h = Harness::new();
    let third = NonZeroU8::new(3).unwrap().into();
    for number in [third, BotNumber::FIRST, second()] {
        h.link.changes.send(number).unwrap();
    }
    let first = h.bot.changed.try_recv().map_err(|_| RecvError::Closed);
    h.bot.fleet_changed(first);
    assert_eq!(h.bot.reloads.len(), 1);
    assert_eq!(h.bot.changed.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test]
async fn a_live_youtube_video_is_no_event_sound() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let script = r#"printf '{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Radio", "live_status": "is_live", "duration": null}'"#;
    let mut h = Harness::with_yt_dlp_and(script, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    h.settle_sounds().await;
    assert!(!h.bot.sounds.contains_key(&Trigger::Party));
}

#[tokio::test]
async fn a_youtube_video_can_be_an_event_sound() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let script = r#"printf '{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Intro", "live_status": "not_live", "duration": 5}'"#;
    let mut h = Harness::with_yt_dlp_and(script, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    h.settle_sounds().await;
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "Intro");
}

#[tokio::test]
async fn an_event_sound_waits_for_a_lookup_slot() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let script = r#"touch "$(dirname "$0")/ran"
printf '{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Intro", "duration": 5}'"#;
    let mut h = Harness::with_yt_dlp_and(script, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let taken = h.take_lookup_slots().await;
    let waited = tokio::time::timeout(Duration::from_millis(200), h.settle_sounds()).await;
    assert!(waited.is_err());
    let ran = h.scripts.as_ref().unwrap().path().join("ran");
    assert!(!ran.exists());

    drop(taken);
    h.settle_sounds().await;
    assert!(ran.exists());
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "Intro");
}

#[tokio::test]
async fn an_event_sound_holds_its_lookup_slot_until_it_is_found() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let script = r#"dir=$(dirname "$0")
echo $$ > "$dir/hang.pid"
while [ ! -e "$dir/go" ]; do sleep 0.01; done
printf '{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Intro", "duration": 5}'"#;
    let mut h = Harness::with_yt_dlp_and(script, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    let free = h.bot.lookup_slots.available_permits();
    let scripts = h.scripts.as_ref().unwrap().path().to_path_buf();
    super::lookups::wait_for(&scripts.join("hang.pid")).await;
    assert_eq!(h.bot.lookup_slots.available_permits(), free - 1);

    fs::write(scripts.join("go"), "").unwrap();
    h.settle_sounds().await;
    assert_eq!(h.bot.lookup_slots.available_permits(), free);
    assert_eq!(h.bot.sounds[&Trigger::Party].title, "Intro");
}

const VIDEO_WITH_FORMATS: &str = r#"printf '{"_type": "video", "id": "5NV6Rdv1a3I", "title": "Get Lucky", "duration": 249, "formats": [{"format_id": "251"}]}'"#;

#[tokio::test]
async fn a_youtube_sound_keeps_no_json_of_its_lookup() {
    let link = Url::parse("https://www.youtube.com/watch?v=5NV6Rdv1a3I").unwrap();
    let mut h = Harness::with_yt_dlp_and(VIDEO_WITH_FORMATS, |config| {
        config.events.on_party.sound = Some(Sound::Link(link));
    });
    h.settle_sounds().await;
    let Location::Youtube { prefetched, .. } = &h.bot.sounds[&Trigger::Party].location else {
        panic!("expected a video");
    };
    assert!(prefetched.is_none());
}
