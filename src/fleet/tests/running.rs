use std::{future::pending, num::NonZeroU8, sync::Arc, time::Duration};

use tokio::{
    sync::{mpsc::error::TryRecvError, oneshot, watch},
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use super::{closed, ends_with_its_client, leaves_when_told, spawned};
use crate::{config::Config, fleet::running::forward};

#[tokio::test(start_paused = true)]
async fn the_client_that_fails_tells_why_the_bot_stopped() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = spawned(async { Err(closed()) }, bot, shutdown);

    let err = f.running.stopped().await.unwrap_err();

    assert!(format!("{err:#}").contains("kicked by Admin"), "{err:#}");
}

#[tokio::test(start_paused = true)]
async fn a_client_that_ends_without_being_asked_is_an_error() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = spawned(async { Ok(()) }, bot, shutdown);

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
    let mut f = spawned(client, async {}, CancellationToken::new());

    let err = f.running.stopped().await.unwrap_err();

    assert!(format!("{err:#}").contains("kicked by Admin"), "{err:#}");
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_ends_while_its_client_runs_is_an_error_after_a_second() {
    let shutdown = CancellationToken::new();
    let client = leaves_when_told(&shutdown, Duration::ZERO);
    let mut f = spawned(client, async {}, shutdown);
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
    let mut f = spawned(client, async { panic!("broken") }, shutdown);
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
    let mut f = spawned(client, async {}, shutdown);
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
    let mut f = spawned(client, async { panic!("broken") }, shutdown);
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
    let mut f = spawned(async { Err(closed()) }, bot, shutdown);

    f.running.stopped().await.unwrap_err();
    let again = timeout(Duration::from_secs(60), f.running.stopped()).await;

    assert!(again.is_err());
}

#[tokio::test(start_paused = true)]
async fn stopping_a_bot_that_stopped_does_nothing() {
    let shutdown = CancellationToken::new();
    let bot = ends_with_its_client(&shutdown, Duration::ZERO);
    let mut f = spawned(async { Err(closed()) }, bot, shutdown);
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
    let f = spawned(client, bot, shutdown);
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
    let f = spawned(client, bot, shutdown);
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
    let f = spawned(client, bot, shutdown);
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
    let f = spawned(client, bot, shutdown);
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
    let mut f = spawned(pending(), pending(), CancellationToken::new());

    assert!(f.running.reload());
    assert!(f.running.reload());

    assert_eq!(f.reloads.try_recv(), Ok(()));
    assert_eq!(f.reloads.try_recv(), Err(TryRecvError::Empty));
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_is_gone_is_not_reloaded() {
    let f = spawned(pending(), pending(), CancellationToken::new());
    drop(f.reloads);

    assert!(!f.running.reload());
}

#[tokio::test(start_paused = true)]
async fn a_stopped_bot_leaves_the_fleet_running() {
    let shutdown = CancellationToken::new();
    let f = spawned(pending(), pending(), shutdown.child_token());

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
    let mut f = spawned(client, bot, token);

    shutdown.cancel();

    f.running.stopped().await.unwrap();
}

#[tokio::test]
async fn the_fleet_gets_the_config_of_a_bot_and_every_change_until_the_bot_ends() {
    let mut first = Config::default();
    first.fleet.bots = NonZeroU8::new(2).unwrap();
    let (bot_tx, bot_rx) = watch::channel(Arc::new(first));
    let (fleet_tx, mut fleet_rx) = watch::channel(Arc::new(Config::default()));
    let task = tokio::spawn(forward(bot_rx, fleet_tx));

    timeout(Duration::from_secs(1), fleet_rx.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fleet_rx.borrow_and_update().fleet.bots.get(), 2);
    let mut changed = Config::default();
    changed.fleet.bots = NonZeroU8::new(3).unwrap();
    bot_tx.send_replace(Arc::new(changed));
    timeout(Duration::from_secs(1), fleet_rx.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fleet_rx.borrow().fleet.bots.get(), 3);
    drop(bot_tx);

    timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
}
