//! The task that keeps the bots of `fleet.bots` running, and `fleet.ready` of them free at
//! home, see `pool`.

use std::{
    collections::{BTreeMap, VecDeque},
    future::pending,
    mem,
    num::NonZeroU8,
    ops::Bound,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow};
use futures::{StreamExt, future::join_all, stream::FuturesUnordered};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until},
};
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::{error, info, warn};

use super::{
    NoBotLeft,
    pool::{Place, Pool},
    running::Running,
};
use crate::{
    config::{BotNumber, Config},
    roster::{Members, Roster, Status},
};

/// How long a bot that stopped on its own waits before it joins again.
const RESTART_AFTER: Duration = Duration::from_secs(10);
/// A bot that started again `MAX_RESTARTS` times in `RESTART_WINDOW` and stops once more
/// stays off.
const RESTART_WINDOW: Duration = Duration::from_secs(5 * 60);
const MAX_RESTARTS: usize = 5;

/// From `Fleet`.
pub(super) enum Command {
    /// SIGHUP, see `Fleet::reload`.
    Reload,
}

/// Starts a bot, a seam for the tests.
pub(super) trait Starter: Send {
    fn start(&mut self, number: BotNumber, shutdown: CancellationToken) -> anyhow::Result<Running>;
}

pub(super) struct Supervisor {
    bots: BTreeMap<BotNumber, Slot>,
    /// `fleet.bots` of the running config.
    wanted: NonZeroU8,
    starter: Box<dyn Starter>,
    /// The running config of the fleet, see `Fleet::config`, for the changes of
    /// `fleet.bots`.
    config: watch::Receiver<Arc<Config>>,
    /// Each bot runs with a child of it, so a bot can be stopped alone and this stops all.
    shutdown: CancellationToken,
    /// Cancels `shutdown` also when the supervisor panics, so no client stays behind.
    _stop_on_drop: DropGuard,
    /// Why the last bot stopped, the error of the fleet when none is left.
    last_error: Option<anyhow::Error>,
    /// The bots tell each other whether each runs, see `roster`.
    roster: Roster,
    /// Wakes the supervisor when a bot is taken or comes home, for `pool`.
    members: watch::Receiver<Members>,
    pool: Pool,
}

/// A bot of `fleet.bots`.
struct Slot {
    state: State,
    /// When it tried to start again, within `RESTART_WINDOW`, oldest first.
    restarts: VecDeque<Instant>,
    /// It was parked and joined because a bot was needed, see `not_joined`.
    from_park: bool,
}

enum State {
    Running(Running),
    /// Stopped on its own or did not start, tries again at this time.
    Waiting(Instant),
    /// Stopped on its own too often, until SIGHUP.
    Down,
    /// Off the server while enough bots are free, see `Pool`. It joins no sooner than this
    /// time, which is later only after it could not join, see `not_joined`.
    Parked(Instant),
}

impl Supervisor {
    /// Starts the first `fleet.ready` of the `wanted` bots, the others wait parked. When a
    /// bot does not start, the bots started before it leave the server again.
    pub(super) async fn start(
        starter: Box<dyn Starter>,
        wanted: NonZeroU8,
        config: watch::Receiver<Arc<Config>>,
        roster: Roster,
    ) -> anyhow::Result<Self> {
        let shutdown = CancellationToken::new();
        let pool = Pool::new(&config.borrow().fleet);
        let mut supervisor = Self {
            bots: BTreeMap::new(),
            wanted,
            starter,
            config,
            _stop_on_drop: shutdown.clone().drop_guard(),
            shutdown,
            last_error: None,
            members: roster.subscribe(),
            roster,
            pool,
        };
        let first = supervisor.pool.at_start(wanted);
        for number in BotNumber::all(wanted).skip(first) {
            supervisor.park(number);
        }
        for number in BotNumber::all(wanted).take(first) {
            let shutdown = supervisor.shutdown.child_token();
            let started = supervisor.starter.start(number, shutdown);
            // A lone bot tells its errors as before, without its name.
            let started = if supervisor.lone() {
                started
            } else {
                started.with_context(|| format!("{number} did not start"))
            };
            match started {
                Ok(running) => {
                    supervisor.roster.running(number);
                    supervisor
                        .bots
                        .insert(number, Slot::new(State::Running(running)));
                }
                Err(err) => {
                    supervisor.stop_all().await;
                    return Err(err);
                }
            }
        }
        Ok(supervisor)
    }

    /// Runs until `commands` closes, then stops the bots, or until every bot stays off,
    /// then tells why the last one stopped, see `NoBotLeft`.
    pub(super) async fn run(mut self, mut commands: mpsc::Receiver<Command>) -> anyhow::Result<()> {
        loop {
            let leave_at = self.balance().await;
            if self
                .bots
                .values()
                .all(|slot| matches!(slot.state, State::Down))
            {
                let why = self.last_error.take();
                return Err(why
                    .unwrap_or_else(|| anyhow!("no bot runs"))
                    .context(NoBotLeft));
            }
            let restart_at = self.next_restart();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Reload) => self.reload(),
                    None => {
                        self.stop_all().await;
                        return Ok(());
                    }
                },
                (number, result) = first_stopped(&mut self.bots) => self.stopped(number, result),
                () = sleep_until(restart_at.unwrap_or_else(Instant::now)),
                    if restart_at.is_some() => self.restart_due(),
                Ok(()) = self.config.changed() => self.follow_config().await,
                // `balance` reads what changed.
                Ok(()) = self.members.changed() => {}
                () = sleep_until(leave_at.unwrap_or_else(Instant::now)),
                    if leave_at.is_some() => {}
            }
        }
    }

    /// Whether this is the only bot of the fleet, its errors do not name it.
    fn lone(&self) -> bool {
        self.wanted.get() == 1
    }

    /// The earliest time a waiting bot starts again.
    fn next_restart(&self) -> Option<Instant> {
        self.bots
            .values()
            .filter_map(|slot| match slot.state {
                State::Waiting(at) => Some(at),
                // So `balance` sees it may join again.
                State::Parked(at) if at > Instant::now() => Some(at),
                State::Running(_) | State::Down | State::Parked(_) => None,
            })
            .min()
    }

    fn stopped(&mut self, number: BotNumber, result: anyhow::Result<()>) {
        // `Ok` only after `shutdown`, and then the bots are no longer watched.
        let err = result
            .err()
            .unwrap_or_else(|| anyhow!("it ended without an error"));
        let from_park = self.bots.get(&number).is_some_and(|slot| slot.from_park);
        let joining = self
            .roster
            .members()
            .get(&number)
            .is_some_and(|member| member.joining);
        if from_park && joining && self.others_run(number) {
            self.not_joined(number, err);
        } else {
            self.failed(number, "stopped", err);
        }
    }

    /// Whether a bot but `number` runs: the server takes the fleet then, so a parked bot it
    /// refuses is likely kept out by a full server, see `not_joined`. With none running a
    /// wrong password or a ban keeps every bot out, and the bots count their restarts, so
    /// the fleet ends instead of trying for ever.
    fn others_run(&self, number: BotNumber) -> bool {
        self.bots
            .iter()
            .any(|(other, slot)| *other != number && matches!(slot.state, State::Running(_)))
    }

    /// A parked bot that was needed did not get on the server, e.g. it is full or refuses
    /// this identity. It does not count against `MAX_RESTARTS`, joining is routine for the
    /// pool, and a full server would put every parked bot off until SIGHUP. It stays parked
    /// for `RESTART_AFTER`, the pool asks the next parked bot meanwhile.
    fn not_joined(&mut self, number: BotNumber, err: anyhow::Error) {
        let Some(slot) = self.bots.get_mut(&number) else {
            return;
        };
        warn!(
            "{number} did not get on the server: {err:#}. It stays parked, the next bot that \
             is needed after {} s may be it",
            RESTART_AFTER.as_secs()
        );
        slot.state = State::Parked(Instant::now() + RESTART_AFTER);
        slot.from_park = false;
        self.roster
            .stopped(number, Status::Refused(format!("{err:#}")));
    }

    /// `number` stopped on its own or did not start, `what` says which: it starts again
    /// after `RESTART_AFTER`, or stays off after too many restarts.
    fn failed(&mut self, number: BotNumber, what: &str, err: anyhow::Error) {
        let lone = self.lone();
        let Some(slot) = self.bots.get_mut(&number) else {
            return;
        };
        let now = Instant::now();
        while slot
            .restarts
            .front()
            .is_some_and(|at| now.duration_since(*at) >= RESTART_WINDOW)
        {
            slot.restarts.pop_front();
        }
        let why = format!("{err:#}");
        let status = if slot.restarts.len() >= MAX_RESTARTS {
            error!(
                "{number} {what}: {why}. It tried to start again {MAX_RESTARTS} times in {} \
                 minutes, it stays off until `systemctl reload tsmusic`",
                RESTART_WINDOW.as_secs() / 60
            );
            slot.state = State::Down;
            Status::Down(why)
        } else {
            warn!(
                "{number} {what}: {why}. It tries again in {} s",
                RESTART_AFTER.as_secs()
            );
            slot.state = State::Waiting(now + RESTART_AFTER);
            Status::Waiting(why)
        };
        self.roster.stopped(number, status);
        // A lone bot tells its errors as before, without its name.
        self.last_error = Some(if lone {
            err
        } else {
            err.context(format!("{number} {what}"))
        });
    }

    fn restart_due(&mut self) {
        let now = Instant::now();
        let due: Vec<BotNumber> = self
            .bots
            .iter()
            .filter(|(_, slot)| matches!(slot.state, State::Waiting(at) if at <= now))
            .map(|(number, _)| *number)
            .collect();
        for number in due {
            if let Some(slot) = self.bots.get_mut(&number) {
                slot.restarts.push_back(now);
            }
            self.start_bot(number);
        }
    }

    fn start_bot(&mut self, number: BotNumber) {
        self.launch(number, false);
    }

    /// A parked bot joins because a bot is needed.
    fn join_parked(&mut self, number: BotNumber) {
        self.launch(number, true);
    }

    fn launch(&mut self, number: BotNumber, from_park: bool) {
        let started = self.starter.start(number, self.shutdown.child_token());
        let slot = self
            .bots
            .entry(number)
            .or_insert_with(|| Slot::new(State::Down));
        slot.from_park = from_park;
        match started {
            Ok(running) => {
                info!("{number} joins the server");
                slot.state = State::Running(running);
                self.roster.running(number);
            }
            Err(err) if from_park && self.others_run(number) => self.not_joined(number, err),
            Err(err) => self.failed(number, "did not start", err),
        }
    }

    /// SIGHUP: the running bots read their config again, the bots that stayed off start
    /// again.
    fn reload(&mut self) {
        for (number, slot) in &mut self.bots {
            match &slot.state {
                State::Running(bot) => {
                    if !bot.reload() {
                        warn!("{number} is not running, its config is not reloaded");
                    }
                }
                State::Down => {
                    info!("{number} tries again after the reload");
                    slot.restarts.clear();
                    slot.state = State::Waiting(Instant::now());
                    self.roster.revived(*number);
                }
                State::Waiting(_) | State::Parked(_) => {}
            }
        }
    }

    /// Keeps `fleet.ready` free bots at home, see `Pool::balance`. Returns when the next free
    /// bot beyond them leaves.
    async fn balance(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let places = self
            .bots
            .iter()
            .map(|(number, slot)| (*number, slot.state.place(now)))
            .collect();
        let moves = {
            let members = self.members.borrow_and_update();
            self.pool.balance(&places, &members, now)
        };
        for number in moves.join {
            self.join_parked(number);
        }
        let mut parked = Vec::new();
        let mut stops = Vec::new();
        for number in moves.leave {
            if let Some(slot) = self.bots.get_mut(&number)
                && matches!(slot.state, State::Running(_))
                && let State::Running(bot) = mem::replace(&mut slot.state, State::Parked(now))
            {
                info!("{number} leaves the server, more than fleet.ready bots are free");
                // At once, so no `!summon` is passed on to it while it leaves.
                self.roster.stopped(number, Status::Parked);
                parked.push(number);
                stops.push(bot.stop());
            }
        }
        join_all(stops).await;
        // Again after the client is gone, so what it wrote last does not stay.
        for number in parked {
            self.roster.stopped(number, Status::Parked);
        }
        moves.next
    }

    /// `number` waits off the server.
    fn park(&mut self, number: BotNumber) {
        info!("{number} waits off the server until it is needed");
        self.bots
            .insert(number, Slot::new(State::Parked(Instant::now())));
        self.roster.stopped(number, Status::Parked);
    }

    /// The running config changed, maybe a key of `[fleet]`.
    async fn follow_config(&mut self) {
        let wanted = {
            let config = self.config.borrow_and_update();
            self.pool.configure(&config.fleet);
            config.fleet.bots
        };
        self.resize(wanted).await;
    }

    /// `fleet.bots` is now `wanted`: the bots above it leave the server, the new ones wait
    /// parked until `balance` lets them join.
    async fn resize(&mut self, wanted: NonZeroU8) {
        if wanted == self.wanted {
            return;
        }
        info!("fleet.bots is now {wanted}, it was {}", self.wanted);
        self.wanted = wanted;
        let above = (Bound::Excluded(BotNumber::from(wanted)), Bound::Unbounded);
        let leaving: Vec<_> = self
            .bots
            .extract_if(above, |_, _| true)
            .filter_map(|(number, slot)| {
                self.roster.remove(number);
                match slot.state {
                    State::Running(bot) => {
                        info!("{number} leaves the server");
                        Some(bot.stop())
                    }
                    State::Waiting(_) | State::Down | State::Parked(_) => {
                        info!("{number} is no longer part of the fleet");
                        None
                    }
                }
            })
            .collect();
        join_all(leaving).await;
        for number in BotNumber::all(wanted) {
            if !self.bots.contains_key(&number) {
                self.park(number);
            }
        }
        if self
            .bots
            .values()
            .all(|slot| matches!(slot.state, State::Down))
        {
            self.last_error = Some(anyhow!(
                "fleet.bots is now {wanted}, and its bots stay off after too many restarts"
            ));
        }
    }

    /// Stops the bots and waits a while for their clients to leave the server, all at once.
    async fn stop_all(self) {
        self.shutdown.cancel();
        join_all(self.bots.into_values().filter_map(|slot| match slot.state {
            State::Running(bot) => Some(bot.stop()),
            State::Waiting(_) | State::Down | State::Parked(_) => None,
        }))
        .await;
    }
}

impl State {
    /// A parked bot that could not join lately is neither free nor parked.
    fn place(&self, now: Instant) -> Place {
        match self {
            State::Running(_) => Place::Running,
            State::Parked(at) if *at <= now => Place::Parked,
            State::Waiting(_) | State::Down | State::Parked(_) => Place::Stopped,
        }
    }
}

impl Slot {
    fn new(state: State) -> Self {
        Self {
            state,
            restarts: VecDeque::new(),
            from_park: false,
        }
    }
}

/// The first running bot that stops on its own, see `Running::stopped`. Safe to drop at
/// any `await`, like `Running::stopped`. Never returns without a running bot.
async fn first_stopped(bots: &mut BTreeMap<BotNumber, Slot>) -> (BotNumber, anyhow::Result<()>) {
    let mut stopped: FuturesUnordered<_> = bots
        .iter_mut()
        .filter_map(|(number, slot)| match &mut slot.state {
            State::Running(bot) => {
                let number = *number;
                Some(async move { (number, bot.stopped().await) })
            }
            State::Waiting(_) | State::Down | State::Parked(_) => None,
        })
        .collect();
    match stopped.next().await {
        Some(stopped) => stopped,
        None => pending().await,
    }
}
