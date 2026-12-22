//! Working time as a straight line, so that dates can be subtracted.

use jiff::civil::{DateTime, Time};
use model::calendar::{DAY_END, DAY_START, WorkDays};
use model::{Link, LinkKind, MINUTES_PER_DAY, Schedule};

use crate::{Plan, date_of};

/// Measures working minutes from some day of the plan, days off left out.
pub(crate) struct WorkLine<'a> {
    days: WorkDays<'a>,
    /// Near the dates in use, because the distance to it decides how many holidays are counted.
    origin: DateTime,
}

impl<'a> WorkLine<'a> {
    pub fn new(plan: &'a Plan) -> Self {
        let first = plan.tasks().iter().find_map(|t| t.schedule.due()).unwrap_or(date_of(0));
        Self { days: plan.calendar().days(false), origin: first.to_datetime(DAY_START) }
    }

    fn at(&self, moment: DateTime) -> i64 {
        self.days.minutes_between(self.origin, moment)
    }

    /// The working days from one day to another. Negative if it is earlier.
    pub fn days_between(&self, from: i32, to: i32) -> i64 {
        let start = |day| date_of(day).to_datetime(DAY_START);
        self.days.minutes_between(start(from), start(to)) / MINUTES_PER_DAY
    }

    /// Where a task starts and finishes. `None` if it has no dates.
    pub fn interval(&self, schedule: &Schedule) -> Option<Interval> {
        match *schedule {
            Schedule::Backlog { .. } => None,
            // A milestone is reached at the end of its day, whatever time it carries.
            Schedule::Milestone { due } => {
                let at = self.at(due.date().to_datetime(DAY_END));
                Some(Interval { start: at, finish: at })
            }
            Schedule::Planned { start, due, .. } => {
                // Midnight means that only a date was given.
                let whole = due.time() == Time::midnight();
                let due = if whole { due.date().to_datetime(DAY_END) } else { due };
                let start = self.at(start);
                Some(Interval { start, finish: self.at(due).max(start) })
            }
        }
    }
}

/// In working minutes on a [`WorkLine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Interval {
    pub start: i64,
    pub finish: i64,
}

impl Interval {
    /// How much later `self` could be before `successor` has to move. Negative if the dates
    /// already contradict the link.
    pub fn slack(self, successor: Self, link: &Link) -> i64 {
        let (from, to) = match link.kind {
            LinkKind::FinishToStart => (self.finish, successor.start),
            LinkKind::StartToStart => (self.start, successor.start),
            LinkKind::FinishToFinish => (self.finish, successor.finish),
            LinkKind::StartToFinish => (self.start, successor.finish),
        };
        (to - from).saturating_sub(link.lag)
    }
}
