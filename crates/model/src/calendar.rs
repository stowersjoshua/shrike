//! Working days, and what moving or resizing a task does to its dates.
//!
//! Results are estimates for display and for the edit that is sent. Wrike knows personal
//! schedules that we do not, so its dates replace ours when it answers.
//!
//! A working day runs from [`DAY_START`] to [`DAY_END`], as Wrike fills in when a date comes
//! without a time. A day off is never the result of moving or resizing: like Wrike, dates snap
//! forward to the next working day. Only a drag knows a direction, see [`WorkCalendar::snap`].

use std::cmp::Ordering;

use jiff::civil::{Date, DateTime, Time};
use jiff::{SignedDuration, ToSpan};

use crate::{MINUTES_PER_DAY, Schedule, WorkCalendar};

pub const DAY_START: Time = Time::constant(9, 0, 0, 0);
pub const DAY_END: Time = Time::constant(17, 0, 0, 0);

/// The longest task Wrike's own views allow.
pub const MAX_DURATION: i64 = 1_095 * MINUTES_PER_DAY;

/// The days a particular task can be worked on.
#[derive(Clone, Copy, Debug)]
pub struct WorkDays<'a> {
    week: [bool; 7],
    holidays: &'a [Date],
}

impl WorkCalendar {
    /// With `work_on_weekends`, only holidays are days off.
    pub fn days(&self, work_on_weekends: bool) -> WorkDays<'_> {
        // A week without any working day would leave nowhere to put a task.
        let all = work_on_weekends || self.workdays == [false; 7];
        WorkDays { week: if all { [true; 7] } else { self.workdays }, holidays: &self.holidays }
    }

    /// A task from the first to the last day, both inclusive, in either order.
    pub fn plan(&self, a: Date, b: Date, work_on_weekends: bool) -> Schedule {
        let days = self.days(work_on_weekends);
        let first = days.on_or_after(a.min(b));
        let last = days.on_or_after(a.max(b));
        planned(first.to_datetime(DAY_START), last.to_datetime(DAY_END), work_on_weekends, &days)
    }

    /// Moves a task so that it begins on `first`, or on the next working day. Keeps the working
    /// duration, so the bar can cover more or fewer days off than before. For a milestone, `first`
    /// is its day. A task without dates stays without dates.
    pub fn move_to(&self, schedule: Schedule, first: Date) -> Schedule {
        match schedule {
            Schedule::Backlog { .. } => schedule,
            Schedule::Milestone { due } => {
                if first == due.date() {
                    return schedule;
                }
                let day = self.days(false).on_or_after(first);
                Schedule::Milestone { due: day.to_datetime(due.time()) }
            }
            Schedule::Planned { start, due, duration, work_on_weekends } => {
                if first == start.date() {
                    return schedule;
                }
                let days = self.days(work_on_weekends);
                let start_day = days.on_or_after(first);
                if start_day == start.date() {
                    return schedule;
                }
                let new_start = start_day.to_datetime(start.time());
                let due = if duration > 0 {
                    days.advance(new_start, duration)
                } else {
                    // Lies on days off only, so there is no working time to keep.
                    let length = due.date().duration_since(start.date());
                    let last = days.on_or_after(start_day.saturating_add(length));
                    last.to_datetime(due.time())
                };
                Schedule::Planned { start: new_start, due, duration, work_on_weekends }
            }
        }
    }

    /// The working day where something dragged from one day to another comes to rest. A day off
    /// snaps in the direction of the drag: otherwise a task that starts on Monday could not be
    /// dragged one or two days back.
    pub fn snap(&self, schedule: &Schedule, from: Date, to: Date) -> Date {
        let days = self.days(weekends(schedule));
        match to.cmp(&from) {
            Ordering::Less => days.on_or_before(to),
            Ordering::Equal => to,
            Ordering::Greater => days.on_or_after(to),
        }
    }

    /// Moves a task by working days, for the keyboard. Negative moves it earlier.
    pub fn move_by(&self, schedule: Schedule, working_days: i64) -> Schedule {
        let Some((first, _)) = schedule.span().filter(|_| working_days != 0) else {
            return schedule;
        };
        self.move_to(schedule, self.days(weekends(&schedule)).step(first, working_days))
    }

    /// Moves the left edge to `first`. The due date stays, and the start never passes it.
    /// Only a planned task has edges.
    pub fn resize_start(&self, schedule: Schedule, first: Date) -> Schedule {
        let Schedule::Planned { start, due, work_on_weekends, .. } = schedule else {
            return schedule;
        };
        if first == start.date() {
            return schedule;
        }
        let days = self.days(work_on_weekends);
        let day = days.on_or_after(first).min(due.date());
        if day == start.date() {
            return schedule;
        }
        planned(day.to_datetime(DAY_START).min(due), due, work_on_weekends, &days)
    }

    /// Moves the right edge to `last`. The start stays, and the due date never passes it.
    pub fn resize_due(&self, schedule: Schedule, last: Date) -> Schedule {
        let Schedule::Planned { start, due, work_on_weekends, .. } = schedule else {
            return schedule;
        };
        if last == due.date() {
            return schedule;
        }
        let days = self.days(work_on_weekends);
        let day = days.on_or_after(last).max(start.date());
        if day == due.date() {
            return schedule;
        }
        planned(start, day.to_datetime(DAY_END).max(start), work_on_weekends, &days)
    }

    /// Changes the working time. The due date follows, the start stays.
    /// For a task without dates this is the estimate. A milestone has no duration.
    pub fn set_duration(&self, schedule: Schedule, minutes: i64) -> Schedule {
        let duration = minutes.clamp(0, MAX_DURATION);
        match schedule {
            Schedule::Backlog { .. } => Schedule::Backlog { duration: Some(duration) },
            Schedule::Milestone { .. } => schedule,
            Schedule::Planned { start, work_on_weekends, .. } => {
                let due = self.days(work_on_weekends).advance(start, duration);
                Schedule::Planned { start, due, duration, work_on_weekends }
            }
        }
    }

    /// Sets the start as typed into a cell. The due date stays, unless the start would pass it;
    /// then the task moves and keeps its duration. Clearing the start makes a milestone.
    pub fn set_start(&self, schedule: Schedule, start: Option<Date>) -> Schedule {
        let Some(first) = start else {
            return match schedule {
                Schedule::Planned { due, .. } => Schedule::Milestone { due },
                other => other,
            };
        };
        match schedule {
            Schedule::Backlog { duration } => self.with_estimate(first, duration),
            Schedule::Milestone { due } => self.plan(first, due.date().max(first), false),
            Schedule::Planned { due, work_on_weekends, .. } => {
                if self.days(work_on_weekends).on_or_after(first) > due.date() {
                    self.move_to(schedule, first)
                } else {
                    self.resize_start(schedule, first)
                }
            }
        }
    }

    /// Sets the due date as typed into a cell. The start stays, unless the due date would pass
    /// it; then the task moves and keeps its duration. Clearing the due date unschedules the task
    /// and keeps its duration as an estimate.
    pub fn set_due(&self, schedule: Schedule, due: Option<Date>) -> Schedule {
        let Some(last) = due else {
            return Schedule::Backlog { duration: schedule.duration() };
        };
        match schedule {
            Schedule::Backlog { duration } => self.ending(last, duration, false),
            Schedule::Milestone { .. } => self.move_to(schedule, last),
            Schedule::Planned { start, duration, work_on_weekends, .. } => {
                if self.days(work_on_weekends).on_or_after(last) < start.date() {
                    self.ending(last, Some(duration), work_on_weekends)
                } else {
                    self.resize_due(schedule, last)
                }
            }
        }
    }

    /// Counts weekends as working days, or stops doing so. Keeps the start and the duration.
    pub fn set_work_on_weekends(&self, schedule: Schedule, on: bool) -> Schedule {
        let Schedule::Planned { start, duration, .. } = schedule else {
            return schedule;
        };
        if weekends(&schedule) == on {
            return schedule;
        }
        let days = self.days(on);
        let start = days.on_or_after(start.date()).to_datetime(start.time());
        let due = days.advance(start, duration);
        Schedule::Planned { start, due, duration, work_on_weekends: on }
    }

    fn with_estimate(&self, first: Date, estimate: Option<i64>) -> Schedule {
        let one_day = self.plan(first, first, false);
        match estimate.filter(|minutes| *minutes > 0) {
            Some(minutes) => self.set_duration(one_day, minutes),
            None => one_day,
        }
    }

    fn ending(&self, last: Date, duration: Option<i64>, work_on_weekends: bool) -> Schedule {
        let days = self.days(work_on_weekends);
        let due = days.on_or_after(last).to_datetime(DAY_END);
        let duration = duration.filter(|minutes| *minutes > 0).unwrap_or(MINUTES_PER_DAY);
        let start = days.advance(due, -duration);
        Schedule::Planned { start, due, duration, work_on_weekends }
    }
}

impl WorkDays<'_> {
    pub fn is_working(&self, day: Date) -> bool {
        self.week[usize::from(day.weekday().to_monday_zero_offset().unsigned_abs())]
            && self.holidays.binary_search(&day).is_err()
    }

    /// The day itself if it is a working day, otherwise the next one.
    pub fn on_or_after(&self, mut day: Date) -> Date {
        while !self.is_working(day) {
            let Ok(next) = day.tomorrow() else { break };
            day = next;
        }
        day
    }

    /// The day itself if it is a working day, otherwise the one before.
    pub fn on_or_before(&self, mut day: Date) -> Date {
        while !self.is_working(day) {
            let Ok(next) = day.yesterday() else { break };
            day = next;
        }
        day
    }

    /// The working day that is `count` working days away. Zero snaps forward.
    pub fn step(&self, mut day: Date, count: i64) -> Date {
        if count == 0 {
            return self.on_or_after(day);
        }
        for _ in 0..count.unsigned_abs() {
            let next = if count > 0 { day.tomorrow() } else { day.yesterday() };
            let Ok(next) = next else { break };
            day = if count > 0 { self.on_or_after(next) } else { self.on_or_before(next) };
        }
        day
    }

    /// The number of working days from `first` to `last`, both inclusive.
    pub fn count(&self, first: Date, last: Date) -> i64 {
        if last < first {
            return 0;
        }
        let total = last.duration_since(first).as_hours() / 24 + 1;
        let per_week = self.week.iter().filter(|on| **on).count();
        let whole_weeks = total / 7 * i64::try_from(per_week).unwrap_or(7);
        let offset = usize::from(first.weekday().to_monday_zero_offset().unsigned_abs());
        let rest = usize::try_from(total % 7).unwrap_or(0);
        let rest = (offset..offset + rest).filter(|day| self.week[day % 7]).count();

        let from = self.holidays.partition_point(|day| *day < first);
        let to = self.holidays.partition_point(|day| *day <= last);
        let holidays = self.holidays[from..to].iter().filter(|day| {
            self.week[usize::from(day.weekday().to_monday_zero_offset().unsigned_abs())]
        });
        whole_weeks + i64::try_from(rest).unwrap_or(0)
            - i64::try_from(holidays.count()).unwrap_or(0)
    }

    /// Working minutes between two moments. Negative if `to` is earlier.
    pub fn minutes_between(&self, from: DateTime, to: DateTime) -> i64 {
        if to < from {
            return -self.minutes_between(to, from);
        }
        let done = |at: DateTime| if self.is_working(at.date()) { minute_of_day(at) } else { 0 };
        // Working days before the last one, each whole, corrected for both ends.
        let days = self.count(from.date(), to.date()) - i64::from(self.is_working(to.date()));
        days * MINUTES_PER_DAY + done(to) - done(from)
    }

    /// The moment after this many working minutes, or before if negative.
    ///
    /// The end of one working day and the start of the next are the same moment in working time.
    /// Going forward gives the end of the day, going backward the start, which is what the due
    /// and start of a task need.
    pub fn advance(&self, at: DateTime, minutes: i64) -> DateTime {
        if minutes == 0 {
            return at;
        }
        let forward = minutes > 0;
        let working = self.is_working(at.date());
        // Work left on the first day in the direction of travel.
        let (day, used) = match (working, forward) {
            (true, true) => (at.date(), minute_of_day(at)),
            (true, false) => (at.date(), MINUTES_PER_DAY - minute_of_day(at)),
            (false, true) => (self.on_or_after(at.date()), 0),
            (false, false) => (self.on_or_before(at.date()), 0),
        };
        // Count from the start of that day; then the last day is never left empty.
        let total = minutes.saturating_abs().saturating_add(used);
        let days = (total - 1) / MINUTES_PER_DAY;
        let rest = total - days * MINUTES_PER_DAY;
        if forward {
            let start = self.step(day, days).to_datetime(DAY_START);
            start.saturating_add(rest.minutes())
        } else {
            let end = self.step(day, -days).to_datetime(DAY_END);
            end.saturating_sub(rest.minutes())
        }
    }

    /// Where work can begin at or after this moment. Friday evening becomes Monday morning.
    pub fn next_start(&self, at: DateTime) -> DateTime {
        let day = self.on_or_after(at.date());
        if day != at.date() {
            day.to_datetime(DAY_START)
        } else if at.time() >= DAY_END {
            self.step(day, 1).to_datetime(DAY_START)
        } else {
            at.max(day.to_datetime(DAY_START))
        }
    }
}

/// Calendar days from one date to another.
pub fn days_between(from: Date, to: Date) -> i64 {
    to.duration_since(from).as_hours() / 24
}

/// Moves a date by calendar days, stopping at the end of the supported range.
pub fn add_days(date: Date, days: i64) -> Date {
    date.saturating_add(SignedDuration::from_hours(
        days.saturating_mul(24).clamp(-MAX_HOURS, MAX_HOURS),
    ))
}

/// More than the whole range of dates.
const MAX_HOURS: i64 = 20_000 * 366 * 24;

/// Working minutes since the start of the day, assuming it is a working day.
fn minute_of_day(at: DateTime) -> i64 {
    let minutes = i64::from(at.hour()) * 60 + i64::from(at.minute());
    (minutes - i64::from(DAY_START.hour()) * 60).clamp(0, MINUTES_PER_DAY)
}

fn planned(start: DateTime, due: DateTime, work_on_weekends: bool, days: &WorkDays) -> Schedule {
    let duration = days.minutes_between(start, due);
    Schedule::Planned { start, due, duration, work_on_weekends }
}

fn weekends(schedule: &Schedule) -> bool {
    matches!(schedule, Schedule::Planned { work_on_weekends: true, .. })
}
