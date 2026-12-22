//! Working days, and moving and resizing tasks.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use jiff::civil::{Date, DateTime, date};
use model::calendar::{DAY_END, DAY_START, add_days, days_between};
use model::{MINUTES_PER_DAY, Schedule, WorkCalendar};
use proptest::prelude::*;

const MON: Date = date(2027, 1, 18);
const WED: Date = date(2027, 1, 20);
const FRI: Date = date(2027, 1, 22);
const SAT: Date = date(2027, 1, 23);
const SUN: Date = date(2027, 1, 24);
const NEXT_MON: Date = date(2027, 1, 25);
const NEXT_TUE: Date = date(2027, 1, 26);

fn week() -> WorkCalendar {
    WorkCalendar::default()
}

fn span(schedule: Schedule) -> (Date, Date) {
    match schedule.span() {
        Some(span) => span,
        None => panic!("{schedule:?} has no dates"),
    }
}

#[test]
fn three_days_from_friday_end_on_tuesday() {
    let task = week().set_duration(week().plan(FRI, FRI, false), 3 * MINUTES_PER_DAY);
    assert_eq!(span(task), (FRI, NEXT_TUE));
}

#[test]
fn friday_to_monday_is_two_working_days() {
    assert_eq!(week().plan(FRI, NEXT_MON, false).duration(), Some(960));
    assert_eq!(week().plan(FRI, NEXT_MON, true).duration(), Some(1920));
}

#[test]
fn holidays_are_days_off_even_when_weekends_are_not() {
    let calendar = WorkCalendar { holidays: vec![WED, SAT], ..week() };
    assert_eq!(calendar.plan(MON, FRI, false).duration(), Some(4 * MINUTES_PER_DAY));
    assert_eq!(calendar.plan(MON, SUN, true).duration(), Some(5 * MINUTES_PER_DAY));
}

#[test]
fn cap_gantt_edit__move_snaps_forward_and_keeps_the_working_duration() {
    let task = week().plan(MON, WED, false);
    let moved = week().move_to(task, SAT);
    assert_eq!(span(moved), (NEXT_MON, date(2027, 1, 27)));
    assert_eq!(moved.duration(), task.duration());

    let across_the_weekend = week().move_to(task, FRI);
    assert_eq!(span(across_the_weekend), (FRI, NEXT_TUE));
}

#[test]
fn cap_gantt_edit__move_snaps_in_the_direction_of_the_drag() {
    let task = week().plan(NEXT_MON, NEXT_TUE, false);
    for (to, lands_on) in [(SUN, FRI), (SAT, FRI), (FRI, FRI), (NEXT_MON, NEXT_MON)] {
        assert_eq!(week().snap(&task, NEXT_MON, to), lands_on);
    }
    assert_eq!(week().snap(&task, FRI, SAT), NEXT_MON);
    let on_weekends = week().set_work_on_weekends(task, true);
    assert_eq!(week().snap(&on_weekends, NEXT_MON, SUN), SUN);
    // Imported tasks can start on a day off. Picking one up must not move it.
    assert_eq!(week().snap(&task, SUN, SUN), SUN);
}

#[test]
fn cap_gantt_edit__keyboard_moves_by_working_days() {
    let task = week().plan(FRI, FRI, false);
    assert_eq!(span(week().move_by(task, 1)), (NEXT_MON, NEXT_MON));
    assert_eq!(span(week().move_by(week().move_by(task, 1), -1)), (FRI, FRI));
}

#[test]
fn cap_gantt_edit__resize_never_crosses_the_other_edge() {
    let task = week().plan(MON, WED, false);
    assert_eq!(span(week().resize_due(task, FRI)), (MON, FRI));
    assert_eq!(span(week().resize_due(task, date(2027, 1, 4))), (MON, MON));
    assert_eq!(span(week().resize_start(task, NEXT_TUE)), (WED, WED));
    assert_eq!(week().resize_due(task, MON).duration(), Some(MINUTES_PER_DAY));
}

#[test]
fn half_days_keep_their_length() {
    let half = week().set_duration(week().plan(FRI, FRI, false), MINUTES_PER_DAY / 2);
    let Schedule::Planned { due, .. } = half else { panic!("{half:?}") };
    assert_eq!(due, FRI.at(13, 0, 0, 0));
    let long = week().set_duration(half, MINUTES_PER_DAY * 3 / 2);
    let Schedule::Planned { due, .. } = long else { panic!("{long:?}") };
    assert_eq!(due, NEXT_MON.at(13, 0, 0, 0));
}

#[test]
fn typed_dates_follow_wrikes_table() {
    let calendar = week();
    let task = calendar.plan(MON, WED, false);
    assert!(calendar.set_start(task, None).is_milestone());
    assert_eq!(calendar.set_due(task, None), Schedule::Backlog { duration: task.duration() });
    assert_eq!(calendar.set_due(calendar.set_due(task, None), Some(WED)), task);
    // Past the other end: the task moves instead of vanishing.
    assert_eq!(span(calendar.set_start(task, Some(FRI))), (FRI, NEXT_TUE));
    assert_eq!(
        span(calendar.set_due(task, Some(date(2027, 1, 13)))),
        (date(2027, 1, 11), date(2027, 1, 13))
    );
}

#[test]
fn a_calendar_without_working_days_does_not_hang() {
    let calendar = WorkCalendar { workdays: [false; 7], holidays: Vec::new() };
    assert_eq!(span(calendar.plan(MON, SUN, false)), (MON, SUN));
}

#[test]
fn the_end_of_time_does_not_hang_or_panic() {
    let task = week().plan(MON, WED, false);
    week().move_to(task, Date::MAX);
    week().move_to(task, Date::MIN);
    week().move_by(task, i64::MAX);
    week().move_by(task, i64::MIN);
    week().set_duration(week().move_to(task, Date::MAX), i64::MAX);
    add_days(MON, i64::MAX);
}

prop_compose! {
    fn any_day()(offset in -800_i64..800) -> Date {
        add_days(MON, offset)
    }
}

prop_compose! {
    fn any_calendar()(
        workdays in any::<[bool; 7]>(),
        mut holidays in proptest::collection::vec(any_day(), 0..40),
    ) -> WorkCalendar {
        holidays.sort_unstable();
        holidays.dedup();
        WorkCalendar { workdays, holidays }
    }
}

prop_compose! {
    /// A task as Wrike would return it for this calendar, half days included.
    fn any_plan()(
        calendar in any_calendar(),
        day in any_day(),
        hour in 9_i8..17,
        minutes in 1_i64..40 * MINUTES_PER_DAY,
        weekends in any::<bool>(),
    ) -> (WorkCalendar, Schedule) {
        let day = calendar.days(weekends).on_or_after(day);
        let start = Schedule::Planned {
            start: day.at(hour, 0, 0, 0),
            due: day.at(hour, 0, 0, 0),
            duration: 0,
            work_on_weekends: weekends,
        };
        let task = calendar.set_duration(start, minutes);
        (calendar, task)
    }
}

fn parts(schedule: Schedule) -> (DateTime, DateTime, i64, bool) {
    match schedule {
        Schedule::Planned { start, due, duration, work_on_weekends } => {
            (start, due, duration, work_on_weekends)
        }
        other => panic!("{other:?} is not planned"),
    }
}

/// Dates on working days, in order, with a duration that fits them.
fn is_sound(calendar: &WorkCalendar, schedule: Schedule) -> Result<(), TestCaseError> {
    let (start, due, duration, weekends) = parts(schedule);
    let days = calendar.days(weekends);
    prop_assert!(start <= due);
    prop_assert!(days.is_working(start.date()), "starts on a day off: {start}");
    prop_assert!(days.is_working(due.date()), "ends on a day off: {due}");
    prop_assert_eq!(days.minutes_between(start, due), duration);
    Ok(())
}

proptest! {
    #[test]
    fn moving_there_and_back_changes_nothing((calendar, task) in any_plan(), to in any_day()) {
        let moved = calendar.move_to(task, to);
        is_sound(&calendar, moved)?;
        prop_assert_eq!(moved.duration(), task.duration());
        prop_assert_eq!(calendar.move_to(moved, span(task).0), task);
    }

    #[test]
    fn moving_by_working_days_and_back_changes_nothing(
        (calendar, task) in any_plan(),
        by in -300_i64..300,
    ) {
        let moved = calendar.move_by(task, by);
        is_sound(&calendar, moved)?;
        prop_assert_eq!(calendar.move_by(moved, -by), task);
        let (first, second) = (span(task).0.min(span(moved).0), span(task).0.max(span(moved).0));
        prop_assert_eq!(calendar.days(parts(task).3).count(first, second), by.abs() + 1);
    }

    #[test]
    fn resizing_moves_one_edge_only((calendar, task) in any_plan(), to in any_day()) {
        let left = calendar.resize_start(task, to);
        is_sound(&calendar, left)?;
        prop_assert_eq!(parts(left).1, parts(task).1);
        let right = calendar.resize_due(task, to);
        is_sound(&calendar, right)?;
        prop_assert_eq!(parts(right).0, parts(task).0);
    }

    #[test]
    fn typed_dates_give_sound_tasks((calendar, task) in any_plan(), to in any_day()) {
        is_sound(&calendar, calendar.set_start(task, Some(to)))?;
        is_sound(&calendar, calendar.set_due(task, Some(to)))?;
        is_sound(&calendar, calendar.set_work_on_weekends(task, true))?;
        is_sound(&calendar, calendar.set_work_on_weekends(task, false))?;
        is_sound(&calendar, calendar.set_start(Schedule::UNSCHEDULED, Some(to)))?;
        is_sound(&calendar, calendar.set_due(Schedule::UNSCHEDULED, Some(to)))?;
    }

    #[test]
    fn counting_agrees_with_looking_at_every_day(
        calendar in any_calendar(),
        weekends in any::<bool>(),
        first in any_day(),
        length in 0_i64..500,
    ) {
        let days = calendar.days(weekends);
        let expected = (0..=length).filter(|i| days.is_working(add_days(first, *i))).count();
        prop_assert_eq!(days.count(first, add_days(first, length)), expected as i64);
        prop_assert_eq!(days_between(first, add_days(first, length)), length);
    }

    #[test]
    fn advancing_agrees_with_measuring(
        calendar in any_calendar(),
        weekends in any::<bool>(),
        day in any_day(),
        minute in 0_i64..24 * 60,
        by in -30_000_i64..30_000,
    ) {
        let days = calendar.days(weekends);
        let at = day.at(0, 0, 0, 0).saturating_add(jiff::Span::new().minutes(minute));
        let there = days.advance(at, by);
        prop_assert_eq!(days.minutes_between(at, there), by);
        prop_assert_eq!(days.minutes_between(there, at), -by);
        let next = days.next_start(at);
        prop_assert!(next >= at && next.time() >= DAY_START && next.time() < DAY_END);
        prop_assert_eq!(days.minutes_between(at, next), 0);
    }
}
