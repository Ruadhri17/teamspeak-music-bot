use std::{
    collections::{BTreeMap, VecDeque},
    future::pending,
    num::NonZeroU8,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;

use super::{bot, closed, ends_with_its_client, leaves_when_told, spawned};
use crate::{
    config::{BotNumber, Config},
    fleet::{
        Fleet, NoBotLeft,
        running::Running,
        supervisor::{Command, Starter, Supervisor},
    },
    roster::{Online, Roster, Seen, Song, Status},
};

#[derive(Clone, Copy)]
enum Behaviour {
    Runs,
    KickedAfter(Duration),
    NoStart,
    LeavesAfter(Duration),
    Hangs,
}

#[derive(Default)]
struct Log {
    roster: Roster,
    started: Vec<BotNumber>,
    tokens: BTreeMap<BotNumber, CancellationToken>,
    reloads: BTreeMap<BotNumber, mpsc::Receiver<()>>,
    next: BTreeMap<BotNumber, VecDeque<Behaviour>>,
}

#[derive(Clone, Default)]
struct Starts(Arc<Mutex<Log>>);

impl Starter for Starts {
    fn start(&mut self, number: BotNumber, shutdown: CancellationToken) -> anyhow::Result<Running> {
        let mut log = self.0.lock().unwrap();
        log.started.push(number);
        if !matches!(
            log.next.get(&number).and_then(|next| next.front()),
            Some(Behaviour::NoStart)
        ) {
            log.roster.started(number, mpsc::channel(1).0);
        }
        let behaviour = log
            .next
            .get_mut(&number)
            .and_then(VecDeque::pop_front)
            .unwrap_or(Behaviour::Runs);
        let bot = ends_with_its_client(&shutdown, Duration::ZERO);
        let fixture = match behaviour {
            Behaviour::NoStart => anyhow::bail!("no identity"),
            Behaviour::Runs => spawned(leaves_when_told(&shutdown, Duration::ZERO), bot, shutdown),
            Behaviour::LeavesAfter(after) => {
                spawned(leaves_when_told(&shutdown, after), bot, shutdown)
            }
            Behaviour::Hangs => spawned(pending(), bot, shutdown),
            Behaviour::KickedAfter(after) => spawned(
                async move {
                    sleep(after).await;
                    Err(closed())
                },
                bot,
                shutdown,
            ),
        };
        log.tokens.insert(number, fixture.shutdown);
        log.reloads.insert(number, fixture.reloads);
        Ok(fixture.running)
    }
}

impl Starts {
    fn then(&self, number: u8, behaviour: Behaviour, times: usize) -> &Self {
        let mut log = self.0.lock().unwrap();
        let next = log.next.entry(bot(number)).or_default();
        next.extend(std::iter::repeat_n(behaviour, times));
        self
    }

    fn starts_of(&self, number: u8) -> usize {
        let log = self.0.lock().unwrap();
        log.started.iter().filter(|n| **n == bot(number)).count()
    }

    fn roster(&self) -> Roster {
        self.0.lock().unwrap().roster.clone()
    }

    fn status(&self, number: u8) -> Option<Status> {
        let roster = self.roster();
        let members = roster.members();
        members
            .get(&bot(number))
            .map(|member| member.status.clone())
    }

    fn started(&self) -> Vec<BotNumber> {
        self.0.lock().unwrap().started.clone()
    }

    fn stopped(&self, number: u8) -> bool {
        self.0.lock().unwrap().tokens[&bot(number)].is_cancelled()
    }

    fn reloaded(&self, number: u8) -> bool {
        let mut log = self.0.lock().unwrap();
        log.reloads
            .get_mut(&bot(number))
            .unwrap()
            .try_recv()
            .is_ok()
    }
}

fn kicked() -> Behaviour {
    Behaviour::KickedAfter(Duration::ZERO)
}

fn config(bots: u8) -> Arc<Config> {
    config_ready(bots, bots)
}

fn config_ready(bots: u8, ready: u8) -> Arc<Config> {
    let mut config = Config::default();
    config.fleet.bots = NonZeroU8::new(bots).unwrap();
    config.fleet.ready = NonZeroU8::new(ready).unwrap();
    Arc::new(config)
}

const LEAVE_AFTER: Duration = Duration::from_secs(5 * 60);

const HOME: u64 = 1;
const GAMING: u64 = 5;

impl Starts {
    fn seen(&self, number: u8, channel: u64) {
        let seen = Seen {
            nickname: format!("DJ Bot {number}"),
            channel,
            channel_name: "Room".to_owned(),
            home: HOME,
        };
        self.roster().seen(bot(number), Some(seen));
    }

    fn online(&self, number: u8) -> Option<Online> {
        self.roster().members()[&bot(number)].online.clone()
    }
}

struct Handle {
    task: JoinHandle<anyhow::Result<()>>,
    commands: mpsc::Sender<Command>,
    config: watch::Sender<Arc<Config>>,
}

async fn start(starts: &Starts, bots: u8) -> anyhow::Result<Supervisor> {
    let (_, config) = watch::channel(config(bots));
    let wanted = NonZeroU8::new(bots).unwrap();
    Supervisor::start(Box::new(starts.clone()), wanted, config, starts.roster()).await
}

async fn run(starts: &Starts, bots: u8) -> Handle {
    run_with(starts, config(bots)).await
}

async fn run_with(starts: &Starts, config: Arc<Config>) -> Handle {
    let wanted = config.fleet.bots;
    let (config_tx, config_rx) = watch::channel(config);
    let supervisor =
        Supervisor::start(Box::new(starts.clone()), wanted, config_rx, starts.roster())
            .await
            .unwrap();
    let (commands, commands_rx) = mpsc::channel(1);
    Handle {
        task: tokio::spawn(supervisor.run(commands_rx)),
        commands,
        config: config_tx,
    }
}

async fn fleet(starts: &Starts, bots: u8) -> Fleet {
    let (_, config) = watch::channel(config(bots));
    let wanted = NonZeroU8::new(bots).unwrap();
    let supervisor = Supervisor::start(
        Box::new(starts.clone()),
        wanted,
        config.clone(),
        starts.roster(),
    )
    .await
    .unwrap();
    Fleet::spawn(supervisor, config)
}

#[tokio::test(start_paused = true)]
async fn the_bots_that_started_leave_when_a_later_one_does_not_start() {
    let starts = Starts::default();
    starts.then(2, Behaviour::NoStart, 1);

    let err = start(&starts, 2).await.err().unwrap();

    assert_eq!(format!("{err:#}"), "bot2 did not start: no identity");
    assert!(starts.stopped(1));
}

#[tokio::test(start_paused = true)]
async fn a_lone_bot_that_does_not_start_tells_why_without_its_name() {
    let starts = Starts::default();
    starts.then(1, Behaviour::NoStart, 1);

    let err = start(&starts, 1).await.err().unwrap();

    assert_eq!(format!("{err:#}"), "no identity");
}

#[tokio::test(start_paused = true)]
async fn a_supervisor_dropped_without_a_stop_stops_its_bots() {
    let starts = Starts::default();
    let supervisor = start(&starts, 2).await.unwrap();

    drop(supervisor);

    assert!(starts.stopped(1));
    assert!(starts.stopped(2));
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_stopped_joins_again_after_ten_seconds_and_the_others_stay() {
    let starts = Starts::default();
    starts.then(2, kicked(), 1);
    let fleet = run(&starts, 2).await;

    sleep(Duration::from_secs(9)).await;
    assert_eq!(starts.starts_of(2), 1);
    sleep(Duration::from_secs(2)).await;

    assert_eq!(starts.starts_of(2), 2);
    assert_eq!(starts.starts_of(1), 1);
    assert!(!starts.stopped(1));
    assert!(!fleet.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_stops_too_often_stays_off_and_the_others_stay() {
    let starts = Starts::default();
    starts.then(2, kicked(), 10);
    let fleet = run(&starts, 2).await;

    sleep(Duration::from_secs(10 * 60)).await;

    assert_eq!(starts.starts_of(2), 6);
    assert!(!starts.stopped(1));
    assert!(!fleet.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_never_starts_again_stays_off_after_five_tries() {
    let starts = Starts::default();
    starts.then(2, kicked(), 1).then(2, Behaviour::NoStart, 10);
    let fleet = run(&starts, 2).await;

    sleep(Duration::from_secs(10 * 60)).await;

    assert_eq!(starts.starts_of(2), 6);
    assert!(!fleet.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn the_restarts_of_long_ago_do_not_count() {
    let starts = Starts::default();
    starts.then(2, Behaviour::KickedAfter(Duration::from_secs(120)), 10);
    let _fleet = run(&starts, 2).await;

    sleep(Duration::from_secs(20 * 60)).await;

    assert_eq!(starts.starts_of(2), 10);
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_does_not_start_again_tries_later() {
    let starts = Starts::default();
    starts.then(2, kicked(), 1).then(2, Behaviour::NoStart, 1);
    let _fleet = run(&starts, 2).await;

    sleep(Duration::from_secs(15)).await;
    assert_eq!(starts.starts_of(2), 2);
    sleep(Duration::from_secs(10)).await;

    assert_eq!(starts.starts_of(2), 3);
    assert!(!starts.stopped(2));
}

#[tokio::test(start_paused = true)]
async fn the_fleet_ends_with_why_its_last_bot_stopped() {
    let starts = Starts::default();
    starts
        .then(1, kicked(), 6)
        .then(2, Behaviour::KickedAfter(Duration::from_secs(1)), 6);
    let fleet = run(&starts, 2).await;

    let err = fleet.task.await.unwrap().unwrap_err();

    let text = format!("{err:#}");
    assert!(
        text.starts_with("every bot stays off: bot2 stopped: "),
        "{text}"
    );
    assert!(text.contains("kicked by Admin"), "{text}");
    assert!(err.downcast_ref::<NoBotLeft>().is_some());
}

#[tokio::test(start_paused = true)]
async fn a_lone_bot_tells_why_it_stopped_without_its_name() {
    let starts = Starts::default();
    starts.then(1, kicked(), 10);
    let fleet = run(&starts, 1).await;

    let err = fleet.task.await.unwrap().unwrap_err();

    let text = format!("{err:#}");
    assert!(text.starts_with("every bot stays off: "), "{text}");
    assert!(text.contains("kicked by Admin"), "{text}");
    assert!(!text.contains("bot1"), "{text}");
    assert!(err.downcast_ref::<NoBotLeft>().is_some());
}

#[tokio::test(start_paused = true)]
async fn a_reload_reaches_the_bots_and_brings_back_one_that_stayed_off() {
    let starts = Starts::default();
    starts.then(2, kicked(), 6);
    let fleet = run(&starts, 2).await;
    sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(starts.starts_of(2), 6);

    fleet.commands.send(Command::Reload).await.unwrap();
    sleep(Duration::from_secs(1)).await;

    assert!(starts.reloaded(1));
    assert_eq!(starts.starts_of(2), 7);
    assert!(!starts.stopped(2));
}

#[tokio::test(start_paused = true)]
async fn a_bot_brought_back_by_a_reload_gets_all_its_restarts_again() {
    let starts = Starts::default();
    starts.then(2, kicked(), 7);
    let fleet = run(&starts, 2).await;
    sleep(Duration::from_secs(60)).await;
    assert_eq!(starts.starts_of(2), 6);

    fleet.commands.send(Command::Reload).await.unwrap();
    sleep(Duration::from_secs(11)).await;

    assert_eq!(starts.starts_of(2), 8);
}

#[tokio::test(start_paused = true)]
async fn bots_join_when_fleet_bots_grows_and_leave_when_it_shrinks() {
    let starts = Starts::default();
    let fleet = run(&starts, 1).await;

    fleet.config.send_replace(config(3));
    sleep(Duration::from_millis(1)).await;
    assert_eq!(starts.started(), [bot(1), bot(2), bot(3)]);

    fleet.config.send_replace(config(2));
    sleep(Duration::from_millis(1)).await;

    assert!(starts.stopped(3));
    assert!(!starts.stopped(2));
    assert!(!starts.stopped(1));
    assert!(!fleet.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_smaller_fleet_keeps_its_last_bot_on_the_server() {
    let starts = Starts::default();
    let fleet = run(&starts, 3).await;

    fleet.config.send_replace(config(2));
    sleep(Duration::from_millis(1)).await;

    assert!(starts.stopped(3));
    assert_eq!(starts.starts_of(2), 1);
    assert_eq!(starts.starts_of(1), 1);
}

#[tokio::test(start_paused = true)]
async fn a_waiting_bot_above_a_smaller_fleet_does_not_join_again() {
    let starts = Starts::default();
    starts.then(3, kicked(), 1);
    let fleet = run(&starts, 3).await;
    sleep(Duration::from_secs(1)).await;

    fleet.config.send_replace(config(2));
    sleep(Duration::from_secs(20)).await;

    assert_eq!(starts.starts_of(3), 1);
    assert!(!fleet.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn the_bots_above_a_smaller_fleet_leave_at_once() {
    let starts = Starts::default();
    let slow = Behaviour::LeavesAfter(Duration::from_secs(3));
    starts.then(2, slow, 1).then(3, slow, 1);
    let fleet = run(&starts, 3).await;
    let begin = Instant::now();

    fleet.config.send_replace(config(1));
    sleep(Duration::from_millis(1)).await;
    fleet.commands.send(Command::Reload).await.unwrap();
    while !starts.reloaded(1) {
        sleep(Duration::from_millis(100)).await;
    }

    assert!(
        begin.elapsed() < Duration::from_secs(5),
        "{:?}",
        begin.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn a_smaller_fleet_of_bots_that_stay_off_ends_and_says_why() {
    let starts = Starts::default();
    starts.then(1, kicked(), 10);
    let fleet = run(&starts, 2).await;
    sleep(Duration::from_secs(10 * 60)).await;
    assert!(!fleet.task.is_finished());

    fleet.config.send_replace(config(1));
    let err = fleet.task.await.unwrap().unwrap_err();

    assert_eq!(
        format!("{err:#}"),
        "every bot stays off: fleet.bots is now 1, and its bots stay off after too many restarts"
    );
    assert!(err.downcast_ref::<NoBotLeft>().is_some());
    assert!(starts.stopped(2));
}

#[tokio::test(start_paused = true)]
async fn a_new_bot_that_does_not_start_tries_later() {
    let starts = Starts::default();
    starts.then(2, Behaviour::NoStart, 1);
    let fleet = run(&starts, 1).await;

    fleet.config.send_replace(config(2));
    sleep(Duration::from_secs(11)).await;

    assert_eq!(starts.starts_of(2), 2);
    assert!(!starts.stopped(2));
}

#[tokio::test(start_paused = true)]
async fn closing_the_commands_stops_every_bot() {
    let starts = Starts::default();
    starts.then(2, kicked(), 1);
    let fleet = run(&starts, 3).await;

    drop(fleet.commands);

    fleet.task.await.unwrap().unwrap();
    for number in 1..=3 {
        assert!(starts.stopped(number), "bot{number}");
    }
}

#[tokio::test(start_paused = true)]
async fn closing_the_commands_stops_the_bots_at_once() {
    let starts = Starts::default();
    for number in 1..=3 {
        starts.then(number, Behaviour::Hangs, 1);
    }
    let fleet = run(&starts, 3).await;
    let begin = Instant::now();

    drop(fleet.commands);
    fleet.task.await.unwrap().unwrap();

    assert!(
        begin.elapsed() < Duration::from_secs(7),
        "{:?}",
        begin.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn an_unchanged_fleet_bots_changes_nothing() {
    let starts = Starts::default();
    let fleet = run(&starts, 2).await;

    fleet.config.send_replace(config(2));
    sleep(Duration::from_millis(1)).await;

    assert_eq!(starts.started().len(), 2);
}

#[tokio::test(start_paused = true)]
async fn the_fleet_stops_its_bots_when_told() {
    let starts = Starts::default();
    let fleet = fleet(&starts, 2).await;

    fleet.stop().await;

    assert!(starts.stopped(1));
    assert!(starts.stopped(2));
}

#[tokio::test(start_paused = true)]
async fn after_its_last_bot_stopped_the_fleet_stops_without_a_panic() {
    let starts = Starts::default();
    starts.then(1, kicked(), 10);
    let mut fleet = fleet(&starts, 1).await;

    let err = fleet.stopped().await.unwrap_err();
    fleet.stop().await;

    assert!(err.downcast_ref::<NoBotLeft>().is_some());
}

#[tokio::test(start_paused = true)]
async fn a_reload_of_the_fleet_reaches_its_bots() {
    let starts = Starts::default();
    let fleet = fleet(&starts, 2).await;

    fleet.reload();
    fleet.reload();
    sleep(Duration::from_millis(1)).await;

    assert!(starts.reloaded(1));
    assert!(starts.reloaded(2));
}

#[tokio::test(start_paused = true)]
async fn the_roster_tells_that_a_bot_waits_and_why_until_it_runs_again() {
    let starts = Starts::default();
    starts.then(2, kicked(), 1);
    let _fleet = run(&starts, 2).await;
    sleep(Duration::from_secs(1)).await;

    let Some(Status::Waiting(why)) = starts.status(2) else {
        panic!("{:?}", starts.status(2));
    };
    assert!(why.contains("kicked by Admin"), "{why}");
    assert_eq!(starts.status(1), Some(Status::Running));
    sleep(Duration::from_secs(10)).await;

    assert_eq!(starts.status(2), Some(Status::Running));
}

#[tokio::test(start_paused = true)]
async fn the_roster_tells_that_a_bot_stays_off_and_waits_again_after_a_reload() {
    let starts = Starts::default();
    starts.then(2, kicked(), 6).then(2, Behaviour::NoStart, 1);
    let fleet = run(&starts, 2).await;
    sleep(Duration::from_secs(10 * 60)).await;
    assert!(
        matches!(starts.status(2), Some(Status::Down(_))),
        "{:?}",
        starts.status(2)
    );

    fleet.commands.send(Command::Reload).await.unwrap();
    sleep(Duration::from_millis(1)).await;

    assert!(
        matches!(starts.status(2), Some(Status::Waiting(_))),
        "{:?}",
        starts.status(2)
    );
}

#[tokio::test(start_paused = true)]
async fn the_bots_above_a_smaller_fleet_leave_the_roster() {
    let starts = Starts::default();
    starts.then(3, kicked(), 1);
    let fleet = run(&starts, 3).await;
    sleep(Duration::from_secs(1)).await;

    fleet.config.send_replace(config(1));
    sleep(Duration::from_millis(1)).await;

    assert_eq!(starts.status(1), Some(Status::Running));
    assert_eq!(starts.status(2), None);
    assert_eq!(starts.status(3), None);
}

#[tokio::test(start_paused = true)]
async fn only_the_ready_bots_join_with_the_service_and_the_others_wait_parked() {
    let starts = Starts::default();

    let _fleet = run_with(&starts, config_ready(3, 1)).await;
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.started(), vec![bot(1)]);
    assert_eq!(starts.status(2), Some(Status::Parked));
    assert_eq!(starts.status(3), Some(Status::Parked));
}

#[tokio::test(start_paused = true)]
async fn when_the_free_bot_is_taken_the_next_one_joins() {
    let starts = Starts::default();
    let _fleet = run_with(&starts, config_ready(3, 1)).await;
    starts.seen(1, HOME);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(starts.started(), vec![bot(1)]);

    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.started(), vec![bot(1), bot(2)]);
    assert_eq!(starts.status(2), Some(Status::Running));
    assert_eq!(starts.status(3), Some(Status::Parked));
}

#[tokio::test(start_paused = true)]
async fn a_free_bot_beyond_ready_leaves_after_leave_after_at_home() {
    let starts = Starts::default();
    let fleet = run_with(&starts, config_ready(2, 2)).await;
    starts.seen(1, HOME);
    starts.seen(2, HOME);
    fleet.config.send_replace(config_ready(2, 1));

    sleep(LEAVE_AFTER - Duration::from_secs(1)).await;
    assert!(!starts.stopped(2));
    sleep(Duration::from_secs(2)).await;

    assert!(starts.stopped(2));
    assert!(!starts.stopped(1));
    assert_eq!(starts.status(2), Some(Status::Parked));
    assert!(starts.online(2).is_none());
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_plays_at_home_does_not_leave_and_a_lower_one_stays_too() {
    let starts = Starts::default();
    let _fleet = run_with(&starts, config_ready(2, 1)).await;
    starts.seen(1, HOME);
    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;
    starts.seen(2, HOME);
    let song = Song {
        name: "Song".to_owned(),
        paused: true,
    };
    starts.roster().playing(bot(2), Some(song));
    starts.seen(1, HOME);

    sleep(Duration::from_secs(60 * 60)).await;

    assert!(!starts.stopped(2));
    assert!(!starts.stopped(1));
}

#[tokio::test(start_paused = true)]
async fn the_new_bots_of_a_larger_fleet_wait_parked_until_needed() {
    let starts = Starts::default();
    let fleet = run_with(&starts, config_ready(1, 1)).await;
    starts.seen(1, HOME);

    fleet.config.send_replace(config_ready(3, 1));
    sleep(Duration::from_secs(1)).await;
    assert_eq!(starts.started(), vec![bot(1)]);
    assert_eq!(starts.status(3), Some(Status::Parked));
    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.started(), vec![bot(1), bot(2)]);
}

#[tokio::test(start_paused = true)]
async fn a_parked_bot_joins_at_once_when_the_free_one_stops() {
    let starts = Starts::default();
    starts.then(1, kicked(), 1);

    let _fleet = run_with(&starts, config_ready(2, 1)).await;
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.started(), vec![bot(1), bot(2)]);
}

#[tokio::test(start_paused = true)]
async fn a_larger_ready_brings_the_parked_bots_at_once() {
    let starts = Starts::default();
    let fleet = run_with(&starts, config_ready(3, 1)).await;

    fleet.config.send_replace(config_ready(3, 3));
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.started(), vec![bot(1), bot(2), bot(3)]);
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_left_joins_again_when_the_free_one_is_taken() {
    let starts = Starts::default();
    let fleet = run_with(&starts, config_ready(2, 2)).await;
    starts.seen(1, HOME);
    starts.seen(2, HOME);
    fleet.config.send_replace(config_ready(2, 1));
    sleep(LEAVE_AFTER + Duration::from_secs(1)).await;
    assert!(starts.stopped(2));

    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.starts_of(2), 2);
    assert!(!starts.stopped(2));
    assert_eq!(starts.status(2), Some(Status::Running));
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_joined_again_waits_the_whole_leave_after_before_it_leaves() {
    let starts = Starts::default();
    let fleet = run_with(&starts, config_ready(2, 2)).await;
    starts.seen(1, HOME);
    starts.seen(2, HOME);
    fleet.config.send_replace(config_ready(2, 1));
    sleep(LEAVE_AFTER + Duration::from_secs(1)).await;
    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;
    starts.seen(2, HOME);
    starts.seen(1, HOME);

    sleep(LEAVE_AFTER - Duration::from_secs(1)).await;
    assert!(!starts.stopped(2));
    sleep(Duration::from_secs(2)).await;

    assert!(starts.stopped(2));
    assert!(!starts.stopped(1));
}

#[tokio::test(start_paused = true)]
async fn a_leaving_bot_is_parked_in_the_roster_before_its_client_is_gone() {
    let starts = Starts::default();
    starts.then(2, Behaviour::LeavesAfter(Duration::from_secs(3)), 1);
    let fleet = run_with(&starts, config_ready(2, 2)).await;
    starts.seen(1, HOME);
    starts.seen(2, HOME);
    fleet.config.send_replace(config_ready(2, 1));

    sleep(LEAVE_AFTER + Duration::from_secs(1)).await;

    assert!(starts.stopped(2));
    assert_eq!(starts.status(2), Some(Status::Parked));
    assert!(starts.online(2).is_none());
}

#[tokio::test(start_paused = true)]
async fn a_parked_bot_that_does_not_start_stays_parked_and_the_next_one_joins() {
    let starts = Starts::default();
    starts.then(2, Behaviour::NoStart, 1);
    let _fleet = run_with(&starts, config_ready(3, 1)).await;

    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.started(), vec![bot(1), bot(2), bot(3)]);
    assert!(matches!(starts.status(2), Some(Status::Refused(_))));
    assert_eq!(starts.status(3), Some(Status::Running));
    sleep(Duration::from_secs(60)).await;
    assert_eq!(starts.starts_of(2), 1);
}

#[tokio::test(start_paused = true)]
async fn a_parked_bot_the_server_refuses_is_tried_again_and_never_goes_down() {
    let starts = Starts::default();
    starts.then(2, kicked(), 100);
    let fleet = run_with(&starts, config_ready(2, 1)).await;

    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;
    assert!(matches!(starts.status(2), Some(Status::Refused(_))));
    sleep(Duration::from_secs(10 * 60)).await;

    assert!(starts.starts_of(2) > 6, "{}", starts.starts_of(2));
    assert!(matches!(starts.status(2), Some(Status::Refused(_))));
    assert!(!starts.stopped(1));
    assert!(!fleet.task.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_parked_bot_that_was_on_the_server_counts_its_restarts_again() {
    let starts = Starts::default();
    starts.then(2, Behaviour::KickedAfter(Duration::from_secs(5)), 1);
    let _fleet = run_with(&starts, config_ready(2, 1)).await;

    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;
    starts.seen(2, HOME);
    sleep(Duration::from_secs(5)).await;

    assert!(matches!(starts.status(2), Some(Status::Waiting(_))));
}

#[tokio::test(start_paused = true)]
async fn once_the_stopped_bot_is_back_the_extra_one_leaves_again() {
    let starts = Starts::default();
    starts.then(1, kicked(), 1);
    let _fleet = run_with(&starts, config_ready(2, 1)).await;
    sleep(Duration::from_secs(1)).await;
    starts.seen(2, HOME);
    sleep(Duration::from_secs(10)).await;
    starts.seen(1, HOME);

    sleep(LEAVE_AFTER).await;

    assert!(starts.stopped(2));
    assert!(!starts.stopped(1));
    assert_eq!(starts.status(2), Some(Status::Parked));
}

#[tokio::test(start_paused = true)]
async fn the_parked_bots_above_a_smaller_fleet_leave_the_roster_and_never_join() {
    let starts = Starts::default();
    let fleet = run_with(&starts, config_ready(3, 1)).await;

    fleet.config.send_replace(config_ready(1, 1));
    sleep(Duration::from_millis(1)).await;
    starts.seen(1, GAMING);
    sleep(Duration::from_secs(1)).await;

    assert_eq!(starts.status(2), None);
    assert_eq!(starts.status(3), None);
    assert_eq!(starts.started(), vec![bot(1)]);
}

#[tokio::test(start_paused = true)]
async fn when_the_server_refuses_every_bot_the_fleet_ends() {
    let starts = Starts::default();
    for number in 1..=3 {
        starts.then(number, kicked(), 100);
    }
    let fleet = run_with(&starts, config_ready(3, 1)).await;

    let ended = tokio::time::timeout(Duration::from_secs(60 * 60), fleet.task).await;

    let err = ended.expect("the fleet ends").unwrap().unwrap_err();
    assert!(err.downcast_ref::<NoBotLeft>().is_some());
    assert!(starts.starts_of(2) <= 6, "{}", starts.starts_of(2));
}
