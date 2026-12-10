use std::{future::pending, sync::Arc, time::Duration};

use tokio::{
    sync::{
        mpsc::{self, error::TryRecvError},
        oneshot, watch,
    },
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{Fleet, running::Running};
use crate::{
    config::Config,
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
async fn stopping_the_fleet_stops_its_bot() {
    let shutdown = CancellationToken::new();
    let f = running(pending(), pending(), shutdown.child_token());
    let fleet = Fleet {
        bot: f.running,
        shutdown: shutdown.clone(),
    };

    fleet.stop().await;

    assert!(shutdown.is_cancelled());
    assert!(f.shutdown.is_cancelled());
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
