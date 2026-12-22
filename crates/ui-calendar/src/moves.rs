//! What dropping something on a day does to its dates. The rules are those of `model::calendar`;
//! this only finds out which day is meant. No GTK.

use jiff::civil::Date;
use model::calendar::WorkDays;
use model::{Schedule, WorkCalendar};

use crate::layout::Grip;

/// The new dates of a task that was grabbed on one day and is now held over another.
///
/// Moving counts working days, so the part of the bar that was grabbed lands under the pointer,
/// also when the way there leads over a weekend.
pub fn dragged(
    calendar: &WorkCalendar,
    schedule: Schedule,
    grip: Grip,
    from: Date,
    to: Date,
) -> Schedule {
    match grip {
        Grip::Start => calendar.resize_start(schedule, to),
        Grip::Due => calendar.resize_due(schedule, to),
        // Its first day may be a day off, which working days cannot count from.
        Grip::Body if schedule.span().is_some_and(|(first, _)| first == from) => {
            calendar.move_to(schedule, to)
        }
        Grip::Body => calendar.move_by(schedule, distance(calendar, schedule, from, to)),
    }
}

/// How many working days a drag goes, for the other selected tasks that move along.
pub fn distance(calendar: &WorkCalendar, schedule: Schedule, from: Date, to: Date) -> i64 {
    let days = calendar.days(works_on_weekends(schedule));
    count(&days, days.on_or_after(from), days.on_or_after(to))
}

fn count(days: &WorkDays, from: Date, to: Date) -> i64 {
    if from <= to { days.count(from, to) - 1 } else { 1 - days.count(to, from) }
}

/// Moves the due date by working days, for the keyboard.
pub fn due_by(calendar: &WorkCalendar, schedule: Schedule, working_days: i64) -> Schedule {
    match schedule {
        Schedule::Planned { due, work_on_weekends, .. } => {
            let last = calendar.days(work_on_weekends).step(due.date(), working_days);
            calendar.resize_due(schedule, last)
        }
        _ => calendar.move_by(schedule, working_days),
    }
}

fn works_on_weekends(schedule: Schedule) -> bool {
    matches!(schedule, Schedule::Planned { work_on_weekends: true, .. })
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use jiff::civil::date;
    use model::MINUTES_PER_DAY;
    use model::calendar::add_days;
    use proptest::prelude::*;

    use super::*;

    fn calendar() -> WorkCalendar {
        WorkCalendar { holidays: vec![date(2027, 1, 25)], ..WorkCalendar::default() }
    }

    #[test]
    fn cap_calendar__drag_moves_by_working_days() {
        let calendar = calendar();
        // Thursday and Friday, grabbed on the Friday and dropped on the Tuesday after a holiday.
        let task = calendar.plan(date(2027, 1, 21), date(2027, 1, 22), false);
        let moved = dragged(&calendar, task, Grip::Body, date(2027, 1, 22), date(2027, 1, 26));
        assert_eq!(moved.span(), Some((date(2027, 1, 22), date(2027, 1, 26))));
        assert_eq!(moved.duration(), Some(2 * MINUTES_PER_DAY));
        // Grabbed on the first day and dropped on a Saturday: the next working day.
        let moved = dragged(&calendar, task, Grip::Body, date(2027, 1, 21), date(2027, 1, 23));
        assert_eq!(moved.start(), Some(date(2027, 1, 26)));
    }

    #[test]
    fn a_milestone_can_leave_a_day_off() {
        let due = date(2027, 1, 23).at(17, 0, 0, 0);
        let (from, to) = (date(2027, 1, 23), date(2027, 1, 26));
        let moved = dragged(&calendar(), Schedule::Milestone { due }, Grip::Body, from, to);
        assert_eq!(moved.due(), Some(to));
    }

    #[test]
    fn dragging_an_end_changes_only_that_date() {
        let calendar = calendar();
        let task = calendar.plan(date(2027, 1, 19), date(2027, 1, 21), false);
        let due = dragged(&calendar, task, Grip::Due, date(2027, 1, 21), date(2027, 1, 28));
        assert_eq!(due.span(), Some((date(2027, 1, 19), date(2027, 1, 28))));
        let start = dragged(&calendar, task, Grip::Start, date(2027, 1, 19), date(2027, 1, 14));
        assert_eq!(start.span(), Some((date(2027, 1, 14), date(2027, 1, 21))));
        assert_eq!(due_by(&calendar, task, 2).due(), Some(date(2027, 1, 26)));
    }

    proptest! {
        /// The day that was grabbed lands where it is dropped, and the working time stays.
        #[test]
        fn the_grabbed_day_follows_the_pointer(
            first in -60_i64..60, length in 0_i64..20, grab in 0_i64..20, by in -60_i64..60,
        ) {
            let calendar = calendar();
            let days = calendar.days(false);
            let day = |n| add_days(date(2027, 1, 18), n);
            let task = calendar.plan(day(first), day(first + length), false);
            let Some((start, last)) = task.span() else { return Ok(()) };
            let grabbed = days.on_or_after(add_days(start, grab).min(last));
            let to = days.on_or_after(add_days(grabbed, by));
            let moved = dragged(&calendar, task, Grip::Body, grabbed, to);
            prop_assert_eq!(moved.duration(), task.duration());
            let Some((new_start, _)) = moved.span() else { return Ok(()) };
            prop_assert_eq!(count(&days, start, grabbed), count(&days, new_start, to));
        }
    }
}
