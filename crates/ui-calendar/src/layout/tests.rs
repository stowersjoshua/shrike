#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use proptest::prelude::*;

use super::*;

const METRICS: Metrics = Metrics { head: 24.0, lane: 20.0, bar: 18.0 };
const GRID: Grid = Grid { width: 700.0, height: 600.0, row: 100.0, scroll: 0.0, metrics: METRICS };

fn span(task: i64, first: Day, last: Day) -> Span {
    Span { task: TaskId(task), first, last, is_summary: false }
}

/// Task, lane and columns of a week.
fn lanes(spans: &[Span], week: Week) -> Vec<(i64, usize, usize, usize)> {
    let lanes = Lanes::new(spans);
    lanes.week(week).iter().map(|s| (spans[s.span].task.0, s.lane, s.from, s.to)).collect()
}

#[test]
fn a_week_begins_on_the_given_weekday() {
    for weekday in [Weekday::Sunday, Weekday::Monday, Weekday::Saturday] {
        let days = Days::starting_on(weekday);
        assert_eq!(days.date(first_day(6_000)).weekday(), weekday);
        let day = date(2027, 1, 18);
        assert_eq!(days.date(days.number(day)), day);
    }
    let sunday = Days::starting_on(Weekday::Sunday);
    assert_eq!(column_of(sunday.number(date(2027, 1, 18))), 1);
}

#[test]
fn cap_calendar__month_shows_a_task_on_each_of_its_days() {
    // From the Thursday of one week to the Tuesday two weeks later.
    let spans = [span(1, 4, 16)];
    assert_eq!(lanes(&spans, 0), [(1, 0, 4, 6)]);
    assert_eq!(lanes(&spans, 1), [(1, 0, 0, 6)]);
    assert_eq!(lanes(&spans, 2), [(1, 0, 0, 2)]);
    assert!(lanes(&spans, 3).is_empty());

    let all = Lanes::new(&spans);
    let ends: Vec<_> = (0..3).map(|w| (all.week(w)[0].begins, all.week(w)[0].ends)).collect();
    assert_eq!(ends, [(true, false), (false, false), (false, true)]);
}

#[test]
fn longer_bars_are_higher_and_gaps_are_used() {
    let spans = [span(1, 0, 0), span(2, 0, 4), span(3, 2, 3), span(4, 5, 6)];
    assert_eq!(lanes(&spans, 0), [(2, 0, 0, 4), (4, 0, 5, 6), (1, 1, 0, 0), (3, 1, 2, 3)]);
}

#[test]
fn what_goes_on_keeps_its_order_in_the_next_week() {
    let spans = [span(1, 0, 3), span(2, 1, 9), span(3, 2, 8), span(4, 7, 13)];
    assert_eq!(lanes(&spans, 0), [(1, 0, 0, 3), (2, 1, 1, 6), (3, 2, 2, 6)]);
    assert_eq!(lanes(&spans, 1), [(2, 0, 0, 2), (3, 1, 0, 1), (4, 2, 0, 6)]);
}

#[test]
fn a_task_with_subtasks_is_below_them() {
    let summary = |task, first, last| Span { is_summary: true, ..span(task, first, last) };
    let spans = [summary(1, 0, 9), span(2, 1, 2), span(3, 2, 8), summary(4, 4, 6)];
    assert_eq!(lanes(&spans, 0), [(2, 0, 1, 2), (3, 1, 2, 6), (1, 2, 0, 6), (4, 3, 4, 6)]);
    assert_eq!(lanes(&spans, 1), [(3, 0, 0, 1), (1, 1, 0, 2)]);
}

#[test]
fn a_full_day_shows_how_many_more_there_are() {
    let spans = [span(1, 0, 6), span(2, 0, 3), span(3, 1, 1), span(4, 1, 1), span(5, 5, 5)];
    let lanes = Lanes::new(&spans);
    let layout = WeekLayout::fit(lanes.week(0), 2);
    let shown: Vec<_> = layout.shown.iter().map(|s| spans[s.span].task.0).collect();
    // The second bar gives its lane to the number, on every day it covers.
    assert_eq!(shown, [1, 5]);
    assert_eq!(layout.more, [1, 3, 1, 1, 0, 0, 0]);
    assert_eq!(WeekLayout::fit(lanes.week(0), 4).more, [0; 7]);
}

#[test]
fn the_ends_of_a_bar_resize_it_and_the_rest_moves_it() {
    let spans = [span(1, 1, 2), span(2, 4, 9)];
    let lanes = Lanes::new(&spans);
    let layout = WeekLayout::fit(lanes.week(0), 3);
    let hit = |x| GRID.hit((x, 30.0), &layout, |_| true);
    let bar = |span, grip, day| Hit::Bar { span, grip, day };
    assert_eq!(hit(104.0), bar(0, Grip::Start, 1));
    assert_eq!(hit(200.0), bar(0, Grip::Body, 2));
    assert_eq!(hit(296.0), bar(0, Grip::Due, 2));
    assert_eq!(hit(350.0), Hit::Day(3));
    // This one goes on in the next week, so it has no end here.
    assert_eq!(hit(699.0), bar(1, Grip::Body, 6));
    assert_eq!(GRID.hit((104.0, 30.0), &layout, |_| false), bar(0, Grip::Body, 1));
}

#[test]
fn a_point_outside_means_the_nearest_day() {
    let grid = Grid { scroll: 250.0, ..GRID };
    assert_eq!(grid.day_at(-5.0, -40.0), first_day(2));
    assert_eq!(grid.day_at(900.0, 5_000.0), first_day(8) + 6);
}

/// Up to forty tasks in five weeks, some of them long.
fn spans() -> impl Strategy<Value = Vec<Span>> {
    let one = (0..35, prop_oneof![4 => 0..4, 1 => 0..40], prop::bool::weighted(0.2));
    prop::collection::vec(one, 0..40).prop_map(|days| {
        let bar = |((first, length, is_summary), id)| Span {
            is_summary,
            ..span(id, first, first + length)
        };
        days.into_iter().zip(1..).map(bar).collect()
    })
}

proptest! {
    /// Every day of every task has exactly one bar, and no two bars share a place.
    #[test]
    fn no_bar_overlaps_and_none_is_lost(spans in spans()) {
        let lanes = Lanes::new(&spans);
        for day in 0..first_day(12) {
            let here: Vec<_> =
                lanes.week(week_of(day)).iter().filter(|s| s.covers(column_of(day))).collect();
            let mut found: Vec<_> = here.iter().map(|s| s.span).collect();
            found.sort_unstable();
            let wanted: Vec<_> = (0..spans.len()).filter(|&at| spans[at].covers(day)).collect();
            prop_assert_eq!(found, wanted);
            let mut used: Vec<_> = here.iter().map(|s| s.lane).collect();
            used.sort_unstable();
            used.dedup();
            prop_assert_eq!(used.len(), here.len());
        }
        for week in 0..12 {
            for segment in lanes.week(week) {
                let span = &spans[segment.span];
                prop_assert_eq!(segment.begins, week_of(span.first) == week);
                prop_assert_eq!(segment.ends, week_of(span.last) == week);
            }
        }
    }

    /// With any number of lanes, what is drawn and what is counted add up to all tasks of a day.
    #[test]
    fn hidden_tasks_are_counted(spans in spans(), capacity in 1_usize..8) {
        let lanes = Lanes::new(&spans);
        for week in 0..12 {
            let layout = WeekLayout::fit(lanes.week(week), capacity);
            for column in 0..7 {
                let day = first_day(week) + column as Day;
                let all = spans.iter().filter(|s| s.covers(day)).count();
                prop_assert_eq!(layout.on(column).count() + layout.more[column], all);
                let lowest = layout.on(column).map(|s| s.lane).max();
                if layout.more[column] > 0 {
                    prop_assert!(lowest.is_none_or(|lane| lane < layout.more_lane));
                } else {
                    prop_assert!(lowest.is_none_or(|lane| lane < capacity));
                }
            }
        }
    }

    /// Bars that go on stay in the same order from week to week.
    #[test]
    fn order_is_stable(spans in spans()) {
        let lanes = Lanes::new(&spans);
        for week in 0..11 {
            let before = lanes.week(week).iter().filter(|s| !s.ends).map(|s| s.span);
            let after = lanes.week(week + 1).iter().filter(|s| !s.begins).map(|s| s.span);
            prop_assert!(before.eq(after));
        }
    }

    /// The rectangles of bars and numbers do not touch, stay inside, and are found again.
    #[test]
    fn pixels_agree_with_the_hit_test(
        spans in spans(),
        width in 200.0..2000.0_f64,
        row in 67.0..400.0_f64,
        scroll in 0.0..300.0_f64,
    ) {
        let lanes = Lanes::new(&spans);
        let grid = Grid { width, height: 900.0, row, scroll, metrics: METRICS };
        let layouts: Vec<_> = (0..12)
            .map(|week| WeekLayout::fit(lanes.week(week), METRICS.capacity(row)))
            .collect();
        for week in grid.weeks().filter(|week| *week < 12) {
            let layout = &layouts[week as usize];
            let mut places = Vec::new();
            for segment in &layout.shown {
                let rect = grid.bar(week, segment);
                prop_assert!(rect.x >= 0.0 && rect.right() <= width + 0.5);
                prop_assert!(rect.bottom() <= grid.row_top(week) + row);
                let (x, y) = (rect.x + rect.width / 2.0, rect.y + 9.0);
                if (0.0..grid.height).contains(&y) {
                    let hit = grid.hit((x, y), layout, |_| true);
                    let found = matches!(hit, Hit::Bar { span, .. } if span == segment.span);
                    prop_assert!(found);
                }
                places.push(rect);
            }
            for column in (0..7).filter(|column| layout.more[*column] > 0) {
                places.push(grid.more(first_day(week) + column as Day, layout));
            }
            for (at, a) in places.iter().enumerate() {
                for b in &places[at + 1..] {
                    let apart = a.right() <= b.x || b.right() <= a.x
                        || a.bottom() <= b.y || b.bottom() <= a.y;
                    prop_assert!(apart, "{a:?} {b:?}");
                }
            }
        }
    }
}
