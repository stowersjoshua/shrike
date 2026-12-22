//! A change that would pass the dates and durations Wrike accepts stops there and says why.

use jiff::civil::Date;
use model::calendar::WorkDays;
use model::limits::{FIRST_DAY, LAST_DAY, Limit};
use model::{Schedule, TaskId};

use crate::Days;

/// Why a change does not go as far as the pointer or the key asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stop {
    pub limit: Limit,
    /// The task that would pass it. When several move, it can be another one than the dragged.
    pub task: TaskId,
}

/// Every day on which Wrike accepts a task.
pub fn accepted_days() -> Days {
    Days::between(FIRST_DAY, LAST_DAY)
}

/// The nearest working day that Wrike accepts.
pub(crate) fn inside(days: &WorkDays<'_>, day: Date) -> (Date, Option<Limit>) {
    let (first, last) = (days.on_or_after(FIRST_DAY), days.on_or_before(LAST_DAY));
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
    let before = first.yesterday().map_or(0, |day| days.count(FIRST_DAY, day));
    let after = last.tomorrow().map_or(0, |day| days.count(day, LAST_DAY));
    Some((before, after))
}
