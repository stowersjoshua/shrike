//! Telling the time by two clocks.
//!
//! Waits have to be as long as they say: a task that is made again too early exists twice, and a
//! check that waits for a clock to catch up may not come for days. So the engine counts time by a
//! clock that nobody can set. What it stores for the next start can only be a time of the clock
//! on the wall. When that one is set, the stored times move along.

use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use store::{IntentState, Store};

use crate::marks::Marks;
use crate::{Engine, MINUTE, Ms, Result, SECOND};

/// Clocks are corrected by a few seconds all the time. Only more than this counts as setting one.
const TOLERANCE: Ms = 10 * SECOND;

/// The current time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    /// The clock on the wall. It may be wrong, and it may be set forward or back at any time.
    pub wall: Timestamp,
    /// The time since any fixed moment, for as long as the engine lives. It must not jump, and it
    /// must go on while the computer sleeps. On Linux this is `CLOCK_BOOTTIME`;
    /// [`std::time::Instant`] stands still during sleep. It may start anew with the next engine.
    pub steady: Duration,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Clock {
    start: Duration,
    /// How far the wall clock is ahead of the engine's time, in milliseconds.
    ahead: i64,
}

impl Clock {
    pub fn new(now: Moment) -> Self {
        Self { start: now.steady, ahead: now.wall.as_millisecond() }
    }
}

impl Marks {
    /// Drops notes from a time when the clock was ahead. Whatever they stand for is done again.
    pub fn forget_the_future(&mut self, wall: Timestamp) {
        let limit = moved(wall, MINUTE);
        self.times.retain(|(_, at)| *at <= limit);
        self.scans.retain(|_, at| *at <= limit);
        self.last_success = self.last_success.filter(|at| *at <= limit);
    }

    /// The clock was set. The notes keep their distance from now.
    fn move_times(&mut self, by: Ms) {
        for (_, at) in &mut self.times {
            *at = moved(*at, by);
        }
        for at in self.scans.values_mut() {
            *at = moved(*at, by);
        }
    }
}

fn moved(at: Timestamp, by: Ms) -> Timestamp {
    let limit = if by < 0 { Timestamp::MIN } else { Timestamp::MAX };
    at.checked_add(SignedDuration::from_millis(by)).unwrap_or(limit)
}

impl Engine {
    pub(crate) fn advance(&mut self, store: &mut Store, now: Moment) -> Result<()> {
        let passed = now.steady.saturating_sub(self.clock.start).as_millis();
        self.now = self.now.max(Ms::try_from(passed).unwrap_or(Ms::MAX));
        self.wall = now.wall;
        self.budget.advance(self.now);
        let ahead = now.wall.as_millisecond() - self.now;
        let set_by = ahead - self.clock.ahead;
        if set_by.abs() < TOLERANCE {
            return Ok(());
        }
        self.clock.ahead = ahead;
        self.marks.move_times(set_by);
        self.last_success = self.last_success.map(|at| moved(at, set_by));
        let by = SignedDuration::from_millis(set_by);
        self.write(store, |_, tx| tx.move_answers(by))?;
        // Their times were noted by the old clock.
        self.release_edits(store, |_| true)
    }

    /// The time on the wall at a moment to come. A moment that is over is in a millisecond.
    pub(crate) fn time_of(&self, at: Ms) -> Timestamp {
        moved(self.wall, (at - self.now).max(1))
    }

    /// The engine's time for a moment that was noted earlier.
    pub(crate) fn ms_of(&self, at: Timestamp) -> Ms {
        self.now - (self.wall.as_millisecond() - at.as_millisecond()).max(0)
    }

    /// The time on the wall at a moment that is over.
    pub(crate) fn wall_of(&self, at: Ms) -> Timestamp {
        moved(self.wall, at - self.now)
    }

    /// Lets edits go at once that wait to be tried again and still have to wait this long.
    pub(crate) fn release_edits(
        &mut self,
        store: &mut Store,
        is_wrong: impl Fn(Ms) -> bool,
    ) -> Result<()> {
        self.push.is_stirred = true;
        self.push.line.refresh(store, self.now, self.wall)?;
        let mut waiting = Vec::new();
        for intent in self.push.line.all() {
            let wait = intent.next_at.map(|at| at.as_millisecond() - self.wall.as_millisecond());
            if intent.state == IntentState::Queued && wait.is_some_and(&is_wrong) {
                waiting.push(intent.id);
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        self.write(store, |_, tx| tx.requeue(&waiting, None, true))
    }
}
