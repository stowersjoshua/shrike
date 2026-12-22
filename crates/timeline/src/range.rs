//! The dates and durations Wrike accepts. A change that would pass them stops there and says why.

use jiff::civil::{Date, date};
use model::calendar::WorkDays;
use model::{MINUTES_PER_DAY, Schedule, TaskId};

use crate::Days;

/// Wrike refuses tasks outside these days.
const FIRST: Date = date(1970, 1, 1);
const LAST: Date = date(2099, 12, 31);
/// Wrike refuses 1,800,000 working minutes and more, which is 3,750 working days.
const LONGEST: i64 = 1_800_000 - 1;
/// The most whole working days that a task can have.
pub(crate) const LONGEST_DAYS: i64 = LONGEST / MINUTES_PER_DAY;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Limit {
    First,
    Last,
    /// The task would have more working time than Wrike accepts.
    Longest,
}

/// Why a change does not go as far as the pointer or the key asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stop {
    pub limit: Limit,
    /// The task that would pass it. When several move, it can be another one than the dragged.
    pub task: TaskId,
}

/// Every day on which Wrike accepts a task.
pub fn accepted_days() -> Days {
    Days::between(FIRST, LAST)
}

/// The limit that these dates pass.
pub(crate) fn passed(schedule: &Schedule) -> Option<Limit> {
    let (first, last) = schedule.span()?;
    if first < FIRST {
        Some(Limit::First)
    } else if last > LAST {
        Some(Limit::Last)
    } else {
        schedule.duration().is_some_and(|minutes| minutes > LONGEST).then_some(Limit::Longest)
    }
}

/// The nearest working day that Wrike accepts.
pub(crate) fn inside(days: &WorkDays<'_>, day: Date) -> (Date, Option<Limit>) {
    let (first, last) = (days.on_or_after(FIRST), days.on_or_before(LAST));
    if day < first {
        (first, Some(Limit::First))
    } else if day > last {
        (last, Some(Limit::Last))
    } else {
        (day, None)
    }
}

/// How many working days a task could move back and on.
pub(crate) fn room(days: &WorkDays<'_>, schedule: &Schedule) -> Option<(i64, i64)> {
    let (first, last) = schedule.span()?;
    let before = first.yesterday().map_or(0, |day| days.count(FIRST, day));
    let after = last.tomorrow().map_or(0, |day| days.count(day, LAST));
    Some((before, after))
}
