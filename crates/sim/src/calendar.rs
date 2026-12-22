//! Working time. A working day is 09:00 to 17:00 without a break, which gives Wrike's 480 minutes.
//!
//! All sums are in seconds of working time, so that moving something there and back is exact.

use jiff::civil::{Date, DateTime, Time};

use api::wire::WeekDay;

const OPENS: i64 = 9 * 3600;
const CLOSES: i64 = 17 * 3600;

/// The last day that Wrike accepts is in 2099.
pub(crate) const LAST_YEAR: i16 = 2099;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Calendar {
    /// Monday first.
    pub week: [bool; 7],
    /// First day, last day, whether these are working days. Later entries win.
    pub exceptions: Vec<(Date, Date, bool)>,
    /// The task's own `workOnWeekends`.
    pub weekends: bool,
}

/// Which side of a night a moment belongs to. 17:00 and 09:00 on the next working day are the same
/// moment in working time: a task starts at the second and ends at the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edge {
    Start,
    End,
}

pub(crate) fn at_opening(date: Date) -> DateTime {
    date.at(9, 0, 0, 0)
}

pub(crate) fn at_closing(date: Date) -> DateTime {
    date.at(17, 0, 0, 0)
}

pub(crate) fn week_of(days: &[WeekDay]) -> [bool; 7] {
    let mut week = [false; 7];
    for (place, day) in WeekDay::KNOWN.iter().enumerate().take(7) {
        week[place] = days.contains(day);
    }
    // A week without work would make every sum endless.
    if week == [false; 7] { [true, true, true, true, true, false, false] } else { week }
}

impl Calendar {
    pub fn is_working_day(&self, date: Date) -> bool {
        let exception =
            self.exceptions.iter().rev().find(|(first, last, _)| (*first..=*last).contains(&date));
        match exception {
            Some((_, _, works)) => *works,
            None => {
                let day = usize::from(date.weekday().to_monday_zero_offset().unsigned_abs());
                self.week[day] || (self.weekends && day >= 5)
            }
        }
    }

    /// Working seconds from one moment to another, negative if `to` is earlier. Sums add up:
    /// a to b plus b to c is a to c.
    pub fn between(&self, from: DateTime, to: DateTime) -> i64 {
        if to < from {
            return -self.between(to, from);
        }
        let mut total = 0;
        let mut day = from.date();
        while day <= to.date() {
            if self.is_working_day(day) {
                let first = if day == from.date() { seconds(from).max(OPENS) } else { OPENS };
                let last = if day == to.date() { seconds(to).min(CLOSES) } else { CLOSES };
                total += (last - first).max(0);
            }
            let Ok(next) = day.tomorrow() else { break };
            day = next;
        }
        total
    }

    /// The moment when this much work is done. `None` if that is after 2099.
    pub fn finish(&self, start: DateTime, work: i64) -> Option<DateTime> {
        if work <= 0 {
            return Some(start);
        }
        let begin = self.settle(start, Edge::Start)?;
        self.forward(begin, work, Edge::End)
    }

    /// Moves a start or an end by an amount of working time.
    pub fn shift(&self, moment: DateTime, by: i64, edge: Edge) -> Option<DateTime> {
        let moment = self.settle(moment, edge)?;
        if by >= 0 { self.forward(moment, by, edge) } else { self.backward(moment, -by, edge) }
    }

    /// The nearest working moment: starts move later, ends move earlier.
    fn settle(&self, moment: DateTime, edge: Edge) -> Option<DateTime> {
        let (day, time) = (moment.date(), seconds(moment));
        let works = self.is_working_day(day);
        match edge {
            Edge::Start if works && time < OPENS => Some(at_opening(day)),
            Edge::Start if works && time < CLOSES => Some(moment),
            Edge::Start => self.next_day(day).map(at_opening),
            Edge::End if works && time > CLOSES => Some(at_closing(day)),
            Edge::End if works && time > OPENS => Some(moment),
            Edge::End => self.previous_day(day).map(at_closing),
        }
    }

    fn forward(&self, from: DateTime, work: i64, edge: Edge) -> Option<DateTime> {
        let (mut day, mut time, mut left) = (from.date(), seconds(from), work);
        loop {
            let today = CLOSES - time;
            if left < today || (left == today && edge == Edge::End) {
                return Some(at(day, time + left));
            }
            left -= today;
            day = self.next_day(day)?;
            time = OPENS;
        }
    }

    fn backward(&self, from: DateTime, work: i64, edge: Edge) -> Option<DateTime> {
        let (mut day, mut time, mut left) = (from.date(), seconds(from), work);
        loop {
            let today = time - OPENS;
            if left < today || (left == today && edge == Edge::Start) {
                return Some(at(day, time - left));
            }
            left -= today;
            day = self.previous_day(day)?;
            time = CLOSES;
        }
    }

    fn next_day(&self, mut day: Date) -> Option<Date> {
        loop {
            day = day.tomorrow().ok().filter(|day| day.year() <= LAST_YEAR)?;
            if self.is_working_day(day) {
                return Some(day);
            }
        }
    }

    fn previous_day(&self, mut day: Date) -> Option<Date> {
        loop {
            day = day.yesterday().ok().filter(|day| day.year() >= 1970)?;
            if self.is_working_day(day) {
                return Some(day);
            }
        }
    }
}

fn seconds(moment: DateTime) -> i64 {
    let time = moment.time();
    i64::from(time.hour()) * 3600 + i64::from(time.minute()) * 60 + i64::from(time.second())
}

fn at(day: Date, seconds: i64) -> DateTime {
    let part = |value: i64| i8::try_from(value).unwrap_or_default();
    let time = Time::new(part(seconds / 3600), part(seconds / 60 % 60), part(seconds % 60), 0);
    day.to_datetime(time.unwrap_or(Time::midnight()))
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;
    use proptest::prelude::*;

    use super::*;

    fn office(weekends: bool) -> Calendar {
        Calendar {
            week: [true, true, true, true, true, false, false],
            // A Wednesday off, and a Saturday on which people work.
            exceptions: vec![
                (date(2026, 3, 11), date(2026, 3, 11), false),
                (date(2026, 3, 14), date(2026, 3, 14), true),
            ],
            weekends,
        }
    }

    #[test]
    fn a_weekend_between_two_days_does_not_count() {
        let (friday, monday) = (date(2026, 3, 6), date(2026, 3, 9));
        let (start, due) = (at_opening(friday), at_closing(monday));
        assert_eq!(office(false).between(start, due), 960 * 60);
        assert_eq!(office(true).between(start, due), 1920 * 60);
        assert_eq!(office(false).finish(start, 960 * 60), Some(due));
    }

    #[test]
    fn exceptions_win_over_the_week() {
        let calendar = office(false);
        assert!(!calendar.is_working_day(date(2026, 3, 11)));
        assert!(calendar.is_working_day(date(2026, 3, 14)));
        let tuesday = at_opening(date(2026, 3, 10));
        assert_eq!(calendar.finish(tuesday, 2 * 28_800), Some(at_closing(date(2026, 3, 12))));
    }

    #[test]
    fn a_calendar_ends_instead_of_running_for_ever() {
        let calendar = office(false);
        assert_eq!(calendar.finish(at_opening(date(2099, 12, 31)), 28_801), None);
    }

    fn moment() -> impl Strategy<Value = DateTime> {
        (0i64..60, 0i64..86_400).prop_map(|(day, time)| {
            at(date(2026, 2, 16).checked_add(jiff::Span::new().days(day)).unwrap(), time)
        })
    }

    proptest! {
        #[test]
        fn sums_add_up(a in moment(), b in moment(), c in moment(), weekends: bool) {
            let calendar = office(weekends);
            prop_assert_eq!(calendar.between(a, b) + calendar.between(b, c), calendar.between(a, c));
        }

        #[test]
        fn work_takes_as_long_as_it_takes(start in moment(), work in 1i64..500_000, weekends: bool) {
            let calendar = office(weekends);
            let due = calendar.finish(start, work).unwrap();
            prop_assert_eq!(calendar.between(start, due), work);
            prop_assert!(calendar.is_working_day(due.date()));
        }

        #[test]
        fn there_and_back(moment in moment(), by in -500_000i64..500_000, end: bool) {
            let calendar = office(false);
            let edge = if end { Edge::End } else { Edge::Start };
            let settled = calendar.shift(moment, 0, edge).unwrap();
            let moved = calendar.shift(settled, by, edge).unwrap();
            prop_assert_eq!(calendar.between(settled, moved), by);
            prop_assert_eq!(calendar.shift(moved, -by, edge).unwrap(), settled);
        }
    }
}
