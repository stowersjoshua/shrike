//! Calendar days as plain numbers.

use jiff::civil::{Date, date};
use model::Schedule;
use model::calendar::{add_days, days_between};

const EPOCH: Date = date(1970, 1, 1);

/// Days since 1970-01-01.
pub fn day_number(date: Date) -> i32 {
    days_between(EPOCH, date) as i32
}

/// The inverse of [`day_number`]. Stops at the first and last date that can be represented.
pub fn date_of(day: i32) -> Date {
    add_days(EPOCH, i64::from(day))
}

/// Whole days from `start` up to, but not including, `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Days {
    pub start: i32,
    pub end: i32,
}

impl Days {
    /// The days a schedule covers. Broken data with the due date before the start counts as one day.
    pub fn of(schedule: &Schedule) -> Option<Self> {
        let (first, last) = schedule.span()?;
        Some(Self::between(first, last))
    }

    /// From `first` to `last`, both included.
    pub fn between(first: Date, last: Date) -> Self {
        let start = day_number(first);
        Self { start, end: (day_number(last) + 1).max(start + 1) }
    }

    pub fn union(self, other: Self) -> Self {
        Self { start: self.start.min(other.start), end: self.end.max(other.end) }
    }

    pub fn contains(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    pub fn first(self) -> Date {
        date_of(self.start)
    }

    pub fn last(self) -> Date {
        date_of(self.end - 1)
    }
}
