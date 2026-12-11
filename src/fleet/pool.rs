//! `fleet.ready` and `fleet.leave_after`: which bots join the server and which leave it, so
//! that `ready` free bots wait at home. A plain function of what the supervisor and the
//! roster hold, tested without a server.

use std::{cmp::Reverse, collections::BTreeMap, num::NonZeroU8, time::Duration};

use tokio::time::Instant;

use crate::{
    config::{BotNumber, FleetConfig},
    roster::{Member, Members},
};

/// Where a bot of `fleet.bots` is, as the supervisor knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Running,
    Parked,
    /// Stopped on its own, it is neither free nor parked.
    Stopped,
}

/// What the supervisor does next.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Moves {
    /// Parked bots that join, the lowest numbers first.
    pub join: Vec<BotNumber>,
    /// Free bots that leave the server.
    pub leave: Vec<BotNumber>,
    /// When the next free bot beyond `ready` has been idle for `leave_after`.
    pub next: Option<Instant>,
}

pub(super) struct Pool {
    ready: usize,
    leave_after: Duration,
    /// Since when each running bot has been idle at home, see `Member::is_idle`.
    idle_since: BTreeMap<BotNumber, Instant>,
}

impl Pool {
    pub(super) fn new(fleet: &FleetConfig) -> Self {
        Self {
            ready: usize::from(fleet.ready.get()),
            leave_after: fleet.leave_after,
            idle_since: BTreeMap::new(),
        }
    }

    /// `fleet.ready` or `fleet.leave_after` changed.
    pub(super) fn configure(&mut self, fleet: &FleetConfig) {
        self.ready = usize::from(fleet.ready.get());
        self.leave_after = fleet.leave_after;
    }

    /// How many of `bots` join with the service, the others start parked.
    pub(super) fn at_start(&self, bots: NonZeroU8) -> usize {
        self.ready.min(usize::from(bots.get()))
    }

    /// Too few free bots: parked bots join. Too many: the free bots beyond `ready` that have
    /// been idle at home for `leave_after` leave, the longest idle first, see
    /// `Member::is_free` and `Member::is_idle`. A bot that plays at home is free for
    /// `!summon`, but it leaves only once idle.
    pub(super) fn balance(
        &mut self,
        places: &BTreeMap<BotNumber, Place>,
        members: &Members,
        now: Instant,
    ) -> Moves {
        let running = |number: &BotNumber| places.get(number) == Some(&Place::Running);
        self.idle_since.retain(|number, _| {
            running(number) && members.get(number).is_some_and(Member::is_idle)
        });
        for number in places.keys().filter(|number| running(number)) {
            if members.get(number).is_some_and(Member::is_idle) {
                self.idle_since.entry(*number).or_insert(now);
            }
        }
        let free = places
            .keys()
            .filter(|number| running(number) && members.get(number).is_none_or(Member::is_free))
            .count();
        let ready = self.ready.min(places.len());
        if free < ready {
            let join = places
                .iter()
                .filter(|(_, place)| **place == Place::Parked)
                .map(|(number, _)| *number)
                .take(ready - free)
                .collect();
            return Moves {
                join,
                ..Moves::default()
            };
        }
        // The longest idle leaves first, on a tie the higher number.
        let mut by_due: Vec<(Instant, Reverse<BotNumber>)> = self
            .idle_since
            .iter()
            .map(|(number, since)| (*since + self.leave_after, Reverse(*number)))
            .collect();
        by_due.sort_unstable();
        by_due.truncate(free - ready);
        let due = by_due.partition_point(|(at, _)| *at <= now);
        Moves {
            join: Vec::new(),
            leave: by_due[..due].iter().map(|(_, number)| number.0).collect(),
            next: by_due.get(due).map(|(at, _)| *at),
        }
    }
}
