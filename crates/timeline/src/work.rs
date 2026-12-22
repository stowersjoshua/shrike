//! Working time as a straight line, so that dates can be subtracted.

use jiff::civil::{Date, DateTime, Time};
use model::calendar::{DAY_END, DAY_START, WorkDays, add_days};
use model::{Link, LinkKind, MINUTES_PER_DAY, Schedule, WorkCalendar};

use crate::{Plan, date_of};

/// Measures working minutes from some day of the plan, days off left out.
pub(crate) struct WorkLine<'a> {
    days: WorkDays<'a>,
    /// For tasks that are also worked on at weekends.
    all_days: WorkDays<'a>,
    /// Near the dates in use, because the distance to it decides how many holidays are counted.
    origin: DateTime,
}

impl<'a> WorkLine<'a> {
    pub fn new(plan: &'a Plan) -> Self {
        let first = plan.tasks().iter().find_map(|t| t.schedule.due()).unwrap_or(date_of(0));
        let calendar = plan.calendar();
        let (days, all_days) = (calendar.days(false), calendar.days(true));
        Self { days, all_days, origin: first.to_datetime(DAY_START) }
    }

    /// How much later the predecessor could be before the successor has to move. Negative if the
    /// dates already contradict the link. Counts the days on which the successor can be worked
    /// on, because it is the one that would move: a Saturday is no time for most tasks, but two
    /// tasks that both use it can be in each other's way.
    pub fn slack(&self, predecessor: &Schedule, successor: &Schedule, link: &Link) -> Option<i64> {
        let weekends = matches!(successor, Schedule::Planned { work_on_weekends: true, .. });
        let days = if weekends { &self.all_days } else { &self.days };
        let (before, after) = (self.on(days, predecessor)?, self.on(days, successor)?);
        Some(before.slack(after, link))
    }

    /// The working days from one day to another. Negative if it is earlier.
    pub fn days_between(&self, from: i32, to: i32) -> i64 {
        let start = |day| date_of(day).to_datetime(DAY_START);
        self.days.minutes_between(start(from), start(to)) / MINUTES_PER_DAY
    }

    /// Where a task starts and finishes. `None` if it has no dates.
    pub fn interval(&self, schedule: &Schedule) -> Option<Interval> {
        self.on(&self.days, schedule)
    }

    fn on(&self, days: &WorkDays<'_>, schedule: &Schedule) -> Option<Interval> {
        let at = |moment: DateTime| days.minutes_between(self.origin, moment);
        match *schedule {
            Schedule::Backlog { .. } => None,
            // A milestone is reached at the end of its day, whatever time it carries.
            Schedule::Milestone { due } => {
                let at = at(due.date().to_datetime(DAY_END));
                Some(Interval { start: at, finish: at })
            }
            Schedule::Planned { start, due, .. } => {
                // Midnight means that only a date was given.
                let whole = due.time() == Time::midnight();
                let due = if whole { due.date().to_datetime(DAY_END) } else { due };
                let start = at(start);
                Some(Interval { start, finish: at(due).max(start) })
            }
        }
    }
}

/// The working day that is `count` working days away, as [`WorkDays::step`] finds it. That walks
/// day by day, which is too slow for hundreds of tasks that move by years in every frame.
pub(crate) fn step(calendar: &WorkCalendar, weekends: bool, day: Date, count: i64) -> Date {
    let days = calendar.days(weekends);
    let per_week = match calendar.workdays.iter().filter(|on| **on).count() {
        some @ 1.. if !weekends => some as i64,
        _ => 7, // Also without any working day, see `WorkCalendar::days`.
    };
    // Whole weeks first, but never the last working day, which decides where it ends.
    let weeks = (count.abs() - 1).max(0) / per_week;
    let (near, passed) = if count > 0 {
        let near = add_days(day, weeks * 7);
        (near, day.tomorrow().map_or(0, |next| days.count(next, near)))
    } else {
        let near = add_days(day, -weeks * 7);
        (near, day.yesterday().map_or(0, |last| days.count(near, last)))
    };
    days.step(near, count - passed * count.signum())
}

/// Moves a task by its own working days.
pub(crate) fn move_by(calendar: &WorkCalendar, schedule: Schedule, count: i64) -> Schedule {
    let weekends = matches!(schedule, Schedule::Planned { work_on_weekends: true, .. });
    match schedule.span().filter(|_| count != 0) {
        Some((first, _)) => calendar.move_to(schedule, step(calendar, weekends, first, count)),
        None => schedule,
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
