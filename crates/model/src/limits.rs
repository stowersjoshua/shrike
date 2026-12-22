//! The dates and durations that Wrike accepts, and the words that say so.
//!
//! [`crate::replay::check`] refuses every edit that passes them. Views ask earlier, so that the
//! user reads the reason where the date was typed or dropped.

use std::fmt;

use jiff::civil::{Date, date};

use crate::{MINUTES_PER_DAY, Schedule};

/// The first and the last day on which Wrike accepts a task.
pub const FIRST_DAY: Date = date(1970, 1, 1);
pub const LAST_DAY: Date = date(2099, 12, 31);
/// Wrike refuses 1,800,000 working minutes and more, which is 3,750 working days.
pub const LONGEST: i64 = 1_800_000 - 1;
/// The most whole working days that a task can have.
pub const LONGEST_DAYS: i64 = LONGEST / MINUTES_PER_DAY;

/// What a task would pass. Shown as a sentence without its period.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Limit {
    First,
    Last,
    /// The task would have more working time than Wrike accepts.
    Longest,
}

impl Limit {
    pub const fn text(self) -> &'static str {
        match self {
            Self::First => "January 1, 1970 is the first date that Wrike accepts",
            Self::Last => "December 31, 2099 is the last date that Wrike accepts",
            Self::Longest => "3,749 working days are the longest duration that Wrike accepts",
        }
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// The limit that a task with these dates passes. `None` if Wrike accepts them.
pub fn passed(schedule: &Schedule) -> Option<Limit> {
    let day = schedule.span().and_then(|(first, last)| day_passed(first).or(day_passed(last)));
    let too_long = || schedule.duration().is_some_and(|minutes| minutes > LONGEST);
    day.or_else(|| too_long().then_some(Limit::Longest))
}

/// The limit that a single day passes.
pub fn day_passed(day: Date) -> Option<Limit> {
    if day < FIRST_DAY {
        Some(Limit::First)
    } else if day > LAST_DAY {
        Some(Limit::Last)
    } else {
        None
    }
}
