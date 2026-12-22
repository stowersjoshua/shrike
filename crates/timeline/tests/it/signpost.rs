//! The pointers to bars that are out of view.

use std::ops::Range;

use jiff::civil::{Date, date};
use model::{LinkKind, Schedule, TaskId};
use proptest::prelude::*;
use timeline::{
    BarKind, Command, Cursor, Days, Hit, Input, Interaction, Item, Metrics, Point, Rect, Scale,
    Side, Signpost, hit_test, nudge,
};

use crate::fixture::{
    METRICS, ROOT, Screen, TODAY, TaskExt, day, link, milestone, plan, planned, task,
};

fn sign(screen: &Screen, id: i64) -> Option<&Signpost> {
    screen.scene.signposts.iter().find(|sign| sign.item == Item::Task(TaskId(id)))
}

fn text(screen: &Screen, id: i64) -> Option<(Side, &str)> {
    sign(screen, id).map(|sign| (sign.side, sign.text.as_str()))
}

/// Shows the days from `first` on.
fn show(screen: &mut Screen, first: Date, width: f64) {
    screen.view.width = width;
    screen.scale =
        Scale::new(screen.scale.pixels_per_day(), f64::from(timeline::day_number(first)), 0.0);
    screen.draw(None);
}

fn hit(screen: &Screen, x: f64, y: f64) -> Hit {
    hit_test(&screen.scene, &screen.rows, screen.view, &METRICS, Point { x, y })
}

#[test]
fn cap_gantt_view__out_of_view_bars_have_a_pointer_with_their_dates() {
    let tasks = vec![
        task(1, "Survey", planned((1, 4), (1, 8))),
        task(2, "Permit", milestone(1, 15)),
        task(3, "Report", planned((3, 1), (3, 5))),
        task(4, "Handover", milestone(4, 2)),
        task(5, "Dive", planned((2, 1), (2, 12))),
        task(6, "Notes", Schedule::UNSCHEDULED),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    show(&mut screen, day(2, 3), 400.0);
    assert_eq!(text(&screen, 1), Some((Side::Before, "Jan 4 → Jan 8")));
    assert_eq!(text(&screen, 2), Some((Side::Before, "Jan 15")));
    assert_eq!(text(&screen, 3), Some((Side::After, "Mar 1 → Mar 5")));
    assert_eq!(text(&screen, 4), Some((Side::After, "Apr 2")));
    // One is partly in view, the other has no bar at all.
    assert_eq!((text(&screen, 5), text(&screen, 6)), (None, None));
    for sign in &screen.scene.signposts {
        let row = sign.row as f64 * METRICS.row_height;
        assert!(sign.rect.y > row && sign.rect.bottom() < row + METRICS.row_height);
        assert!((sign.arrow.middle() - sign.rect.middle()).abs() < 1e-9);
        let distance = match sign.side {
            Side::Before => sign.rect.x,
            Side::After => 400.0 - sign.rect.right(),
        };
        assert!((distance - 4.0).abs() < 1e-9, "at the edge: {sign:?}");
        assert!(sign.rect.x <= sign.arrow.x && sign.arrow.right() <= sign.rect.right());
        let text = sign.text_x(20.0);
        assert!(text > sign.rect.x && text + 20.0 < sign.rect.right());
    }
}

#[test]
fn cap_gantt_view__out_of_view_pointers_name_the_year_where_it_is_in_doubt() {
    let old = Schedule::Planned {
        start: date(2024, 11, 25).at(9, 0, 0, 0),
        due: date(2024, 12, 6).at(17, 0, 0, 0),
        duration: 4_800,
        work_on_weekends: false,
    };
    let mut screen = Screen::new(plan(vec![task(1, "Survey", old)], Vec::new()));
    show(&mut screen, day(1, 4), 800.0);
    assert_eq!(text(&screen, 1), Some((Side::Before, "11/25/24 → 12/6/24")));
}

#[test]
fn cap_gantt_view__out_of_view_projects_have_a_pointer_too() {
    let tasks = vec![
        task(1, "Survey", planned((3, 1), (3, 5))).within(crate::fixture::AIRFRAME),
        task(2, "Report", planned((3, 8), (3, 10))).within(crate::fixture::NAVIGATION),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    show(&mut screen, day(1, 20), 400.0);
    let of_folder = |id| screen.scene.signposts.iter().find(|s| s.item == Item::Folder(id));
    let airframe = of_folder(crate::fixture::AIRFRAME).unwrap();
    assert_eq!((airframe.side, airframe.text.as_str()), (Side::After, "Mar 1 → Mar 5"));
    // The project itself is due on February 5, which is on screen and still marked.
    let bar = screen.scene.bars.iter().find(|bar| bar.row == airframe.row).unwrap();
    assert_eq!(bar.kind, BarKind::Summary);
    assert!(bar.ticks[1].is_some_and(|x| (0.0..400.0).contains(&x)));
    assert!(of_folder(crate::fixture::NAVIGATION).is_some());
    assert!(of_folder(ROOT).is_none(), "the root is not listed");
}

#[test]
fn a_parent_whose_subtasks_are_in_view_is_in_view() {
    let tasks = vec![
        task(1, "Survey", planned((1, 4), (1, 5))),
        task(2, "Dive", planned((1, 20), (1, 29))).below(&[1]),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    show(&mut screen, day(1, 14), 400.0);
    assert_eq!(text(&screen, 1), None, "its thin line crosses the edge");
    let row = screen.rows.rows_of(TaskId(1)).next().unwrap();
    assert!(screen.scene.bars.iter().any(|bar| bar.row == row));
    show(&mut screen, day(3, 1), 400.0);
    assert_eq!(text(&screen, 1), Some((Side::Before, "Jan 4 → Jan 5")));
}

#[test]
fn a_pointer_says_less_where_there_is_less_room() {
    let tasks = vec![
        task(1, "Survey", planned((3, 1), (3, 5))),
        task(2, "Permit", planned((1, 4), (1, 5))),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    let mut seen = Vec::new();
    for width in [160.0, 90.0, 40.0, 10.0] {
        show(&mut screen, day(2, 1), width);
        for sign in &screen.scene.signposts {
            assert!(sign.rect.x >= 0.0 && sign.rect.right() <= width, "{sign:?}");
        }
        // The nearer end: the start of what comes later, the end of what was before.
        seen.push([1, 2].map(|id| sign(&screen, id).map(|sign| sign.text.clone())));
    }
    let expected = [
        [Some("Mar 1 → Mar 5"), Some("Jan 4 → Jan 5")],
        [Some("Mar 1"), Some("Jan 5")],
        [Some(""), Some("")],
        [None, None],
    ]
    .map(|texts| texts.map(|text| text.map(str::to_owned)));
    assert_eq!(seen, expected);
}

#[test]
fn a_pointer_keeps_clear_of_the_line_for_today_if_it_can() {
    let schedule = planned((1, 4), (1, 5));
    let mut screen = Screen::new(plan(vec![task(1, "Survey", schedule)], Vec::new()));
    let mut right_and_text = |first: Date| {
        show(&mut screen, first, 400.0);
        let today = timeline::today_x(screen.scale, TODAY);
        let sign = sign(&screen, 1).unwrap();
        (sign.rect.right() < today, sign.text.clone())
    };
    assert_eq!(right_and_text(day(1, 8)), (true, "Jan 4 → Jan 5".to_owned()));
    assert_eq!(right_and_text(day(1, 13)), (true, "Jan 5".to_owned()));
    // No room at all before the line, which then runs behind the text as it does behind titles.
    assert_eq!(right_and_text(day(1, 17)), (false, "Jan 4 → Jan 5".to_owned()));
}

#[test]
fn cap_gantt_view__out_of_view_a_click_finds_the_pointer_and_not_the_bar() {
    let schedule = planned((1, 4), (1, 8));
    let mut screen = Screen::new(plan(vec![task(1, "Survey", schedule)], Vec::new()));
    // The bar ends right at the edge, so that its handle would still be on screen.
    show(&mut screen, day(1, 9), 400.0);
    let sign = sign(&screen, 1).unwrap().clone();
    let expected = Hit::Signpost { row: sign.row, item: sign.item };
    for x in [0.0, 1.0, sign.rect.x, sign.arrow.middle_x(), sign.rect.right() - 1.0] {
        assert_eq!(hit(&screen, x, sign.rect.middle()), expected, "at {x}");
    }
    assert_eq!(hit(&screen, sign.rect.right() + 8.0, sign.rect.middle()), Hit::Row(sign.row));
    assert_ne!(hit(&screen, 5.0, sign.rect.middle() + METRICS.row_height), expected);

    // It is something to click, and dragging it does nothing.
    let mut pointer = Interaction::new();
    let at = Point { x: sign.arrow.middle_x(), y: sign.rect.middle() };
    pointer.handle(&screen.stage(), Input::Motion { at, shift: false });
    assert_eq!((pointer.hover(), pointer.cursor()), (Some(expected), Cursor::Pointer));
    pointer.handle(&screen.stage(), Input::Press { at, shift: false });
    let clicked = pointer.handle(&screen.stage(), Input::Release { at, shift: false }).clicked;
    assert_eq!(clicked, Some(expected));
    pointer.handle(&screen.stage(), Input::Press { at, shift: false });
    let away = Point { x: at.x + 60.0, ..at };
    pointer.handle(&screen.stage(), Input::Motion { at: away, shift: false });
    assert!(!pointer.is_dragging());
    let released = pointer.handle(&screen.stage(), Input::Release { at: away, shift: false });
    assert_eq!((released.edits, released.clicked), (None, None));
}

#[test]
fn a_new_link_can_be_let_go_on_a_pointer_without_a_change() {
    let tasks = vec![
        task(1, "Survey", planned((1, 4), (1, 8))),
        task(2, "Report", planned((1, 25), (1, 29))),
    ];
    let mut screen = Screen::new(plan(tasks, Vec::new()));
    show(&mut screen, day(1, 20), 400.0);
    let bar = screen.scene.bars.iter().find(|bar| bar.task() == Some(TaskId(2))).unwrap();
    let from = bar.handles[0].unwrap();
    let to = sign(&screen, 1).unwrap().rect;
    let to = Point { x: to.middle_x(), y: to.middle() };
    let mut pointer = Interaction::new();
    pointer.handle(&screen.stage(), Input::Press { at: from, shift: false });
    pointer.handle(&screen.stage(), Input::Motion { at: to, shift: false });
    assert!(pointer.is_dragging());
    assert_eq!(pointer.preview().unwrap().link.unwrap().target, None);
    let done = pointer.handle(&screen.stage(), Input::Release { at: to, shift: false });
    assert!(done.edits.is_none() && done.refused.is_none());
}

#[test]
fn a_bar_that_is_moved_by_keys_takes_its_pointer_along() {
    let schedule = planned((1, 4), (1, 8));
    let mut screen = Screen::new(plan(vec![task(1, "Survey", schedule)], Vec::new()));
    show(&mut screen, day(1, 18), 400.0);
    let preview = nudge(&screen.plan, TaskId(1), Command::Move(1)).unwrap();
    screen.draw(Some(&preview));
    assert_eq!(text(&screen, 1), Some((Side::Before, "Jan 5 → Jan 11")));
    let preview = nudge(&screen.plan, TaskId(1), Command::Move(20)).unwrap();
    screen.draw(Some(&preview));
    assert_eq!(text(&screen, 1), None);
}

#[test]
fn a_level_link_leaves_room_for_the_pointer_in_its_row() {
    // The line goes from the old bar around the end of the later one, along the whole row.
    let tasks = vec![
        task(1, "Survey", planned((1, 4), (1, 8))),
        task(2, "Report", planned((1, 20), (1, 29))),
    ];
    let links = vec![link(1, 1, 2, LinkKind::FinishToFinish, 0)];
    let mut screen = Screen::new(plan(tasks, links));
    show(&mut screen, day(1, 18), 400.0);
    let sign = sign(&screen, 1).unwrap();
    assert_eq!(sign.text, "Jan 4 → Jan 8");
    let gaps = screen.scene.links[0].gaps;
    assert_eq!(gaps, [Some((sign.rect.x, sign.rect.right())), None]);
}

const KINDS: [LinkKind; 4] = [
    LinkKind::FinishToStart,
    LinkKind::StartToStart,
    LinkKind::FinishToFinish,
    LinkKind::StartToFinish,
];

fn overlap(a: Rect, b: Rect) -> bool {
    let apart = |from: f64, to: f64| to - from < 1e-6;
    !apart(a.x, b.right())
        && !apart(b.x, a.right())
        && !apart(a.y, b.bottom())
        && !apart(b.y, a.bottom())
}

/// The pieces of line that are drawn, without the gaps.
fn pieces(screen: &Screen) -> Vec<Rect> {
    let mut found = Vec::new();
    for link in &screen.scene.links {
        let points = link.route.points();
        for piece in points.windows(2) {
            let (a, b) = (piece[0], piece[1]);
            let line = |from: f64, to: f64| Rect {
                x: from,
                y: a.y.min(b.y),
                width: to - from,
                height: (a.y - b.y).abs(),
            };
            let (from, to) = (a.x.min(b.x), a.x.max(b.x));
            match link.gap_at(a, b) {
                Some((left, right)) => {
                    let sides = [(from, to.min(left)), (from.max(right), to)];
                    found.extend(sides.into_iter().filter(|(a, b)| a < b).map(|(a, b)| line(a, b)));
                }
                None => found.push(line(from, to)),
            }
        }
    }
    found
}

proptest! {
    /// Whatever the plan and the dates on screen: a row has its bar in view or a pointer to it, and
    /// pointers cover no line, no bar and nothing outside of the timeline.
    #[test]
    fn cap_gantt_view__out_of_view_pointers_cover_nothing(
        tasks in prop::collection::vec((0..120i32, 1..30i32, any::<bool>()), 2..14),
        joined in prop::collection::vec((0..14usize, 0..14usize, 0..4usize), 0..14),
        left in -20.0..140.0,
        zoom in 0.6..40.0,
        width in 120.0..900.0,
        comfortable in any::<bool>(),
    ) {
        let first = timeline::day_number(day(1, 4));
        let all = tasks.iter().enumerate().map(|(at, (start, length, is_milestone))| {
            let (start, due) = (timeline::date_of(first + start), timeline::date_of(first + start + length));
            let schedule = if *is_milestone {
                Schedule::Milestone { due: due.at(17, 0, 0, 0) }
            } else {
                Schedule::Planned {
                    start: start.at(9, 0, 0, 0),
                    due: due.at(17, 0, 0, 0),
                    duration: 480,
                    work_on_weekends: true,
                }
            };
            task(at as i64 + 1, "Survey", schedule)
        });
        let links = joined.iter().enumerate().filter(|(_, (a, b, _))| {
            a != b && *a < tasks.len() && *b < tasks.len()
        });
        let links = links
            .map(|(id, (a, b, kind))| link(id as i64 + 1, *a as i64 + 1, *b as i64 + 1, KINDS[*kind], 0))
            .collect();
        let mut screen = Screen::new(plan(all.collect(), links));
        screen.view.width = width;
        screen.scale = Scale::new(zoom, f64::from(first) + left, 0.0);
        let metrics = if comfortable { Metrics::COMFORTABLE } else { Metrics::COMPACT };
        screen.scene =
            timeline::layout(&screen.rows, screen.scale, screen.view, &metrics, TODAY, None);

        let pieces = pieces(&screen);
        for sign in &screen.scene.signposts {
            prop_assert!(sign.rect.x >= 0.0 && sign.rect.right() <= width, "{sign:?}");
            for piece in &pieces {
                prop_assert!(!overlap(sign.rect, *piece), "{sign:?} covers {piece:?}");
            }
            for bar in &screen.scene.bars {
                prop_assert!(!overlap(sign.rect, bar.rect), "{sign:?} covers {bar:?}");
            }
        }
        for at in screen.scene.rows.clone() {
            let Some(row) = screen.rows.get(at).filter(|row| row.span.is_some()) else { continue };
            let bar = screen.scene.bars.iter().find(|bar| bar.row == at);
            let sign = screen.scene.signpost(at);
            if let Some(bar) = bar {
                let in_view = bar.rect.right() >= 1.0 && bar.rect.x <= width - 1.0;
                prop_assert!(in_view != sign.is_some() || row.expandable, "{bar:?}, {sign:?}");
            }
            // Only where upright lines leave no space for as much as an arrow is there nothing.
            prop_assert!(bar.is_some() || sign.is_some() || !pieces.is_empty(), "row {at}");
        }
    }
}

/// The days on the screen after opening a chart with these bars, from and until.
fn opened(bars: &[(i32, i32)], today: Date, width: f64) -> Range<f64> {
    let bars = bars.iter().map(|&(start, end)| Days { start, end });
    Scale::new(10.0, 0.0, 0.0).opening(bars, today, width).visible(width)
}

#[test]
fn a_chart_opens_at_today_if_anything_is_near() {
    let now = timeline::day_number(TODAY);
    let around_today = opened(&[], TODAY, 600.0);
    assert!(around_today.contains(&f64::from(now)));
    // Hundreds of days ago, and one next week.
    let near = [(now - 900, now - 800), (now + 7, now + 9)];
    assert_eq!(opened(&near, TODAY, 600.0), around_today);
    // A long one that covers all that is on screen counts too.
    assert_eq!(opened(&[(now - 900, now + 900)], TODAY, 600.0), around_today);
    // A plan that began a short while ago is shown from its beginning.
    let recent = opened(&[(now - 30, now - 20), (now + 90, now + 95)], TODAY, 600.0);
    assert!((recent.start - f64::from(now - 30)).abs() < 3.0);
    assert!(recent.contains(&f64::from(now)));
}

#[test]
fn a_chart_with_nothing_near_today_opens_at_the_nearest_bar() {
    let now = timeline::day_number(TODAY);
    let past = [(now - 900, now - 890), (now - 210, now - 200), (now - 400, now - 390)];
    let shown = opened(&past, TODAY, 600.0);
    assert!(shown.start < f64::from(now - 210) && shown.end > f64::from(now - 200), "{shown:?}");
    let both = [(now - 900, now - 890), (now + 100, now + 110)];
    let shown = opened(&both, TODAY, 600.0);
    assert!(shown.start < f64::from(now + 100) && shown.end > f64::from(now + 110), "{shown:?}");
    // The start of one that is longer than the window.
    let shown = opened(&[(now + 100, now + 900)], TODAY, 600.0);
    assert!((shown.start - f64::from(now + 100)).abs() < 3.0, "{shown:?}");
}
