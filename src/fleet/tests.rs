use std::{fs, future::pending, num::NonZeroU8, path::Path, sync::Arc, time::Duration};

use secrecy::SecretString;

use tokio::{
    sync::{
        mpsc::{self, error::TryRecvError},
        oneshot, watch,
    },
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;
use tracing::Span;

use super::{Fleet, Plan, identity_file, plans, running::Running};
use crate::{
    config::{BotNumber, Config, ConfigLocation, Reach},
    secrets::{Proxy, Secret},
    teamspeak::{TeamspeakError, TeamspeakResult},
};

struct Fixture {
    running: Running,
    reloads: mpsc::Receiver<()>,
    shutdown: CancellationToken,
}

fn running(
    client: impl Future<Output = TeamspeakResult<()>> + Send + 'static,
    bot: impl Future<Output = ()> + Send + 'static,
    shutdown: CancellationToken,
) -> Fixture {
    let (reload, reloads) = mpsc::channel(1);
    let (_, config) = watch::channel(Arc::new(Config::default()));
    Fixture {
        running: Running::new(
            tokio::spawn(client),
            tokio::spawn(bot),
            reload,
            config,
            shutdown.clone(),
            Span::none(),
        ),
        reloads,
        shutdown,
    }
}

fn leaves_when_told(
    shutdown: &CancellationToken,
    after: Duration,
) -> impl Future<Output = TeamspeakResult<()>> + use<> {
    let shutdown = shutdown.clone();
    async move {
        shutdown.cancelled().await;
        sleep(after).await;
        Ok(())
    }
}

fn ends_with_its_client(
    shutdown: &CancellationToken,
    after: Duration,
) -> impl Future<Output = ()> + use<> {
    let shutdown = shutdown.clone();
    async move {
        shutdown.cancelled().await;
        sleep(after).await;
    }
}

fn closed() -> TeamspeakError {
    TeamspeakError::Closed("kicked by Admin".into())
}

#[tokio::test(start_paused = true)]
async fn the_client_that_fails_tells_why_the_bot_stopped() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = running(async { Err(closed()) }, bot, shutdown);

    let err = f.running.stopped().await.unwrap_err();

    assert!(format!("{err:#}").contains("kicked by Admin"), "{err:#}");
}

#[tokio::test(start_paused = true)]
async fn a_client_that_ends_without_being_asked_is_an_error() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = running(async { Ok(()) }, bot, shutdown);

    let err = f.running.stopped().await.unwrap_err();

    assert!(
        format!("{err:#}").contains("without being asked"),
        "{err:#}"
    );
}

#[tokio::test(start_paused = true)]
async fn the_client_explains_a_bot_that_ended_just_before_it() {
    let client = async {
        sleep(Duration::from_millis(500)).await;
        Err(closed())
    };
    let mut f = running(client, async {}, CancellationToken::new());

    let err = f.running.stopped().await.unwrap_err();

    assert!(format!("{err:#}").contains("kicked by Admin"), "{err:#}");
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_ends_while_its_client_runs_is_an_error_after_a_second() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::ZERO);
    let mut f = running(client, async {}, shutdown);
    let start = Instant::now();

    let err = f.running.stopped().await.unwrap_err();

    assert!(format!("{err:#}").contains("still running"), "{err:#}");
    assert_eq!(start.elapsed(), Duration::from_secs(1));
    assert!(f.shutdown.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn a_panicked_bot_makes_its_client_leave_the_server() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::from_secs(2));
    let mut f = running(client, async { panic!("broken") }, shutdown);
    let start = Instant::now();

    let err = f.running.stopped().await.unwrap_err();

    assert!(format!("{err:#}").contains("panicked"), "{err:#}");
    assert!(f.shutdown.is_cancelled());
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn waiting_for_the_client_survives_being_dropped() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::ZERO);
    let mut f = running(client, async {}, shutdown);
    let start = Instant::now();

    let first = timeout(Duration::from_millis(500), f.running.stopped()).await;
    let err = f.running.stopped().await.unwrap_err();

    assert!(first.is_err());
    assert!(format!("{err:#}").contains("still running"), "{err:#}");
    assert_eq!(start.elapsed(), Duration::from_secs(1));
}

#[tokio::test(start_paused = true)]
async fn the_reason_survives_a_drop_while_the_client_leaves() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::from_secs(2));
    let mut f = running(client, async { panic!("broken") }, shutdown);
    let start = Instant::now();

    let first = timeout(Duration::from_secs(1), f.running.stopped()).await;
    let err = f.running.stopped().await.unwrap_err();

    assert!(first.is_err());
    assert!(format!("{err:#}").contains("panicked"), "{err:#}");
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_stopped_does_not_stop_again() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = running(async { Err(closed()) }, bot, shutdown);

    f.running.stopped().await.unwrap_err();
    let again = timeout(Duration::from_secs(60), f.running.stopped()).await;

    assert!(again.is_err());
}

#[tokio::test(start_paused = true)]
async fn stopping_a_bot_that_stopped_does_nothing() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = running(async { Err(closed()) }, bot, shutdown);
    f.running.stopped().await.unwrap_err();
    let start = Instant::now();

    f.running.stop().await;

    assert_eq!(start.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn stop_tells_the_client_to_leave_and_waits_for_it() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::from_secs(2));
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let f = running(client, bot, shutdown);
    let start = Instant::now();

    f.running.stop().await;

    assert!(f.shutdown.is_cancelled());
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}

#[tokio::test(start_paused = true)]
async fn stop_aborts_a_client_that_hangs() {
    let shutdown = CancellationToken::new();
    let (alive, gone) = oneshot::channel::<()>();
    let client = async move {
        let _alive = alive;
        pending().await
    };
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let f = running(client, bot, shutdown);
    let start = Instant::now();

    f.running.stop().await;

    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert!(matches!(
        timeout(Duration::from_secs(60), gone).await,
        Ok(Err(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn stop_waits_for_the_bot_after_its_client() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::ZERO);
    let bot = ends_with_its_client(&shutdown, Duration::from_millis(300));
    let f = running(client, bot, shutdown);
    let start = Instant::now();

    f.running.stop().await;

    assert_eq!(start.elapsed(), Duration::from_millis(300));
}

#[tokio::test(start_paused = true)]
async fn stop_aborts_a_bot_that_hangs() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::ZERO);
    let (alive, gone) = oneshot::channel::<()>();
    let bot = async move {
        let _alive = alive;
        pending().await
    };
    let f = running(client, bot, shutdown);
    let start = Instant::now();

    f.running.stop().await;

    assert_eq!(start.elapsed(), Duration::from_secs(1));
    assert!(matches!(
        timeout(Duration::from_secs(60), gone).await,
        Ok(Err(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn a_second_reload_before_the_first_ran_is_dropped() {
    let mut f = running(pending(), pending(), CancellationToken::new());

    assert!(f.running.reload());
    assert!(f.running.reload());

    assert_eq!(f.reloads.try_recv(), Ok(()));
    assert_eq!(f.reloads.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_is_gone_is_not_reloaded() {
    let f = running(pending(), pending(), CancellationToken::new());
    drop(f.reloads);

    assert!(!f.running.reload());
}

#[tokio::test(start_paused = true)]
async fn stopping_the_fleet_stops_its_bots_at_once() {
    let shutdown = CancellationToken::new();
    let first = shutdown.child_token();
    let second = shutdown.child_token();
    let a = running(
        leaves_when_told(&first, Duration::from_secs(3)),
        pending(),
        first,
    );
    let b = running(
        leaves_when_told(&second, Duration::from_secs(3)),
        pending(),
        second,
    );
    let fleet = Fleet {
        bots: vec![(bot(1), a.running), (bot(2), b.running)],
        shutdown: shutdown.clone(),
    };
    let start = Instant::now();

    fleet.stop().await;

    assert!(a.shutdown.is_cancelled());
    assert!(b.shutdown.is_cancelled());
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[tokio::test(start_paused = true)]
async fn the_fleet_stops_when_a_bot_stops_and_names_it() {
    let shutdown = CancellationToken::new();
    let first = shutdown.child_token();
    let second = shutdown.child_token();
    let a = running(pending(), pending(), first);
    let b = running(async { Err(closed()) }, pending(), second);
    let mut fleet = Fleet {
        bots: vec![(bot(1), a.running), (bot(2), b.running)],
        shutdown: shutdown.clone(),
    };

    let err = fleet.stopped().await.unwrap_err();

    assert!(format!("{err:#}").starts_with("bot2 stopped: "), "{err:#}");
    assert!(!a.shutdown.is_cancelled());
    fleet.stop().await;
    assert!(a.shutdown.is_cancelled());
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

fn bot(n: u8) -> BotNumber {
    NonZeroU8::new(n).unwrap().into()
}

#[tokio::test(start_paused = true)]
async fn a_stopped_bot_leaves_the_fleet_running() {
    let shutdown = CancellationToken::new();
    let f = running(pending(), pending(), shutdown.child_token());

    f.running.stop().await;

    assert!(f.shutdown.is_cancelled());
    assert!(!shutdown.is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn the_shutdown_of_the_fleet_reaches_the_client_of_its_bot() {
    let shutdown = CancellationToken::new();
    let token = shutdown.child_token();
    let client = leaves_when_told(&token, Duration::ZERO);
    let bot = ends_with_its_client(&token, Duration::ZERO);
    let mut f = running(client, bot, token);

    shutdown.cancel();

    f.running.stopped().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_lone_bot_tells_why_it_stopped_without_its_name() {
    let shutdown = CancellationToken::new();
    let f = running(async { Err(closed()) }, pending(), shutdown.child_token());
    let mut fleet = Fleet {
        bots: vec![(bot(1), f.running)],
        shutdown,
    };

    let err = fleet.stopped().await.unwrap_err();

    assert!(!format!("{err:#}").starts_with("bot1"), "{err:#}");
}

#[tokio::test(start_paused = true)]
async fn sighup_reaches_every_bot_of_the_fleet() {
    let shutdown = CancellationToken::new();
    let mut a = running(pending(), pending(), shutdown.child_token());
    let mut b = running(pending(), pending(), shutdown.child_token());
    let fleet = Fleet {
        bots: vec![(bot(1), a.running), (bot(2), b.running)],
        shutdown,
    };

    fleet.reload();

    assert_eq!(a.reloads.try_recv(), Ok(()));
    assert_eq!(b.reloads.try_recv(), Ok(()));
}

fn fleet_files(bots: u8, own: &str) -> (tempfile::TempDir, ConfigLocation) {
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

#[test]
fn every_bot_of_the_fleet_has_its_own_files_and_number_and_the_shared_link() {
    let (dir, location) = fleet_files(3, "[teamspeak]\nnickname = \"Second\"\n");
    let mut first = location.for_bot(bot(1)).load().unwrap();
    first.sources.youtube.proxy = Some(proxy());

    let plans = plans(first, &location).unwrap();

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
fn a_bot_sets_its_own_keys_in_its_file_until_a_smaller_fleet_restarts() {
    let (_dir, location) = fleet_files(3, "");
    let first = location.for_bot(bot(1)).load().unwrap();
    let plans = plans(first, &location).unwrap();
    fs::write(location.file_path(), "[fleet]\nbots = 1\n").unwrap();

    let set = plans[2]
        .location
        .set("teamspeak.nickname", "DJ Bot", false)
        .unwrap();

    assert_eq!(set.reach, Reach::Bot(bot(3)));
}

#[test]
fn a_broken_file_of_a_later_bot_stops_the_fleet_before_it_connects() {
    let (_dir, location) = fleet_files(2, "[teamspeak]\nnickname = 5\n");
    let first = location.for_bot(bot(1)).load().unwrap();

    let err = plans(first, &location).err().unwrap();

    assert!(
        format!("{err:#}").starts_with("bot2 did not start: "),
        "{err:#}"
    );
}

fn plan(number: u8) -> Plan {
    Plan {
        number: bot(number),
        config: Config::default(),
        location: ConfigLocation::new("config.toml".into()).unwrap(),
        identity: "identity.toml".into(),
        link: crate::bot::FleetLink::new(NonZeroU8::MIN.into()),
        span: Span::none(),
    }
}

#[tokio::test(start_paused = true)]
async fn the_bots_that_started_leave_when_a_later_one_does_not_start() {
    let mut tokens = Vec::new();

    let err = Fleet::launch(vec![plan(1), plan(2)], |plan, shutdown| {
        if plan.number == bot(2) {
            anyhow::bail!("no identity");
        }
        tokens.push(shutdown.clone());
        Ok(running(pending(), pending(), shutdown).running)
    })
    .await
    .err()
    .unwrap();

    assert_eq!(format!("{err:#}"), "bot2 did not start: no identity");
    assert!(tokens[0].is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn a_lone_bot_that_does_not_start_tells_why_without_its_name() {
    let err = Fleet::launch(vec![plan(1)], |_, _| anyhow::bail!("no identity"))
        .await
        .err()
        .unwrap();

    assert_eq!(format!("{err:#}"), "no identity");
}
