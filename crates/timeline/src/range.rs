//! The dates Wrike accepts. A change that would pass them stops there and says why.

use jiff::civil::{Date, date};
use model::calendar::WorkDays;
use model::{Schedule, TaskId};

/// Wrike refuses tasks outside these days.
const FIRST: Date = date(1970, 1, 1);
const LAST: Date = date(2099, 12, 31);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Limit {
    First,
    Last,
}

/// Why a change does not go as far as the pointer or the key asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stop {
    pub limit: Limit,
    /// The task that would pass it. When several move, it can be another one than the dragged.
    pub task: TaskId,
}

/// The limit that these dates pass.
pub(crate) fn passed(schedule: &Schedule) -> Option<Limit> {
    let (first, last) = schedule.span()?;
    if first < FIRST { Some(Limit::First) } else { (last > LAST).then_some(Limit::Last) }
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
