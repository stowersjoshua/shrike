use std::fmt::Write;

use model::{LinkKind, TaskId};
use proptest::prelude::*;
use timeline::{
    BarKind, End, Hit, Item, Metrics, Point, Port, Rect, Scale, Viewport, hit_test, layout, route,
};

use crate::fixture::{
    METRICS, Screen, TODAY, day, harbor_drone, link, milestone, plan, planned, task,
};

fn screen() -> Screen {
    let set = harbor_drone();
    Screen::new(plan(set.tasks, set.links))
}

/// The scene as text, one line per bar and link, in whole pixels.
fn text(screen: &Screen) -> String {
    let mut out = String::new();
    let point = |p: Point| format!("{:.0},{:.0}", p.x, p.y);
    for bar in &screen.scene.bars {
        let title = match bar.item {
            Item::Folder(id) => screen.plan.catalog().folders[&id].title.clone(),
            Item::Task(id) => screen.plan.task(id).map_or_else(String::new, |t| t.title.clone()),
        };
        let Rect { x, y, width, height } = bar.rect;
        let _ = write!(
            out,
            "{:<9} {title:<25} {x:.0},{y:.0} {width:.0}x{height:.0}",
            format!("{:?}", bar.kind)
        );
        let _ = write!(out, "  label {}", point(bar.label));
        for (name, handle) in ["start", "finish"].into_iter().zip(bar.handles) {
            if let Some(handle) = handle {
                let _ = write!(out, "  {name} {}", point(handle));
            }
        }
        for tick in bar.ticks.into_iter().flatten() {
            let _ = write!(out, "  tick {tick:.0}");
        }
        if let Some((from, to)) = bar.spill {
            let _ = write!(out, "  subtasks {from:.0}..{to:.0}");
        }
        out.push('\n');
    }
    for link in &screen.scene.links {
        let points: Vec<String> = link.route.points().iter().map(|p| point(*p)).collect();
        let conflict = if link.conflict { "  conflict" } else { "" };
        let _ = writeln!(
            out,
            "{:?} {}  {}  tip {}{conflict}",
            link.kind,
            link.link.0,
            points.join(" "),
            point(link.route.tip())
        );
    }
    out
}

#[test]
fn cap_gantt_view__bars_and_links_of_a_small_plan() {
    insta::assert_snapshot!(text(&screen()));
}

#[test]
fn cap_gantt_view__bars_cover_whole_days_and_unscheduled_tasks_have_none() {
    let screen = screen();
    let bar = |id| screen.scene.bars.iter().find(|b| b.task() == Some(TaskId(id)));
    let x = |on| screen.scale.x_of(f64::from(timeline::day_number(on)));
    let hull = bar(1).unwrap();
    // Monday to Friday, both included.
    assert_eq!((hull.rect.x, hull.rect.right()), (x(day(1, 4)), x(day(1, 9))));
    assert_eq!(bar(3).unwrap().kind, BarKind::Milestone);
    assert!(bar(7).is_none());
    assert!(screen.rows.rows_of(TaskId(7)).next().is_some());
}

#[test]
fn cap_gantt_view__scale_lays_out_only_visible_rows() {
    let dates = planned((1, 4), (1, 8));
    let plan = plan((1..=5_000).map(|id| task(id, "Survey", dates)).collect(), Vec::new());
    let mut screen = Screen::new(plan);
    // Two empty-looking folders: only the project is listed, above the tasks.
    screen.view.scroll = 28_000.0;
    screen.draw(None);
    assert_eq!(screen.scene.rows, 1_000..1_015);
    assert_eq!(screen.scene.bars.len(), 15);
    screen.scale = screen.scale.scroll_by(5_000.0);
    screen.draw(None);
    assert_eq!(screen.scene.bars.len(), 0);
}

#[test]
fn a_link_between_rows_out_of_view_is_kept_if_it_passes_through() {
    let dates = planned((1, 4), (1, 8));
    let later = planned((1, 18), (1, 22));
    let mut tasks: Vec<_> = (1..=100).map(|id| task(id, "Survey", dates)).collect();
    tasks[99].schedule = later;
    let links =
        vec![link(1, 1, 100, LinkKind::FinishToStart, 0), link(2, 1, 2, LinkKind::StartToStart, 0)];
    let mut screen = Screen::new(plan(tasks, links));
    screen.view.scroll = 1_000.0;
    screen.draw(None);
    assert_eq!(screen.scene.links.iter().map(|l| l.link.0).collect::<Vec<_>>(), [1]);
}

#[test]
fn links_whose_dates_do_not_hold_are_in_conflict() {
    let tasks = vec![
        task(1, "Survey", planned((1, 4), (1, 8))),
        task(2, "Report", planned((1, 11), (1, 12))),
        task(3, "Handover", milestone(1, 11)),
    ];
    let conflict = |id, kind, lag| {
        let links = vec![link(1, 1, id, kind, lag)];
        Screen::new(plan(tasks.clone(), links)).scene.links[0].conflict
    };
    // A weekend is no gap.
    assert!(!conflict(2, LinkKind::FinishToStart, 0));
    assert!(conflict(2, LinkKind::FinishToStart, 1));
    assert!(!conflict(2, LinkKind::StartToStart, 5));
    assert!(conflict(2, LinkKind::StartToStart, 6));
    assert!(!conflict(3, LinkKind::FinishToFinish, 1));
    assert!(conflict(3, LinkKind::FinishToFinish, 2));
}

const KINDS: [LinkKind; 4] = [
    LinkKind::FinishToStart,
    LinkKind::StartToStart,
    LinkKind::FinishToFinish,
    LinkKind::StartToFinish,
];

fn port(bar: Rect, end: End) -> Port {
    let x = if end == End::Start { bar.x } else { bar.right() };
    Port { at: Point { x, y: bar.middle() }, end }
}

fn ends(kind: LinkKind) -> (End, End) {
    match kind {
        LinkKind::FinishToStart => (End::Finish, End::Start),
        LinkKind::StartToStart => (End::Start, End::Start),
        LinkKind::FinishToFinish => (End::Finish, End::Finish),
        LinkKind::StartToFinish => (End::Start, End::Finish),
    }
}

/// Whether a horizontal or vertical piece passes through the inside of a bar.
fn crosses(a: Point, b: Point, bar: Rect) -> bool {
    let apart =
        |a: f64, b: f64, from: f64, to: f64| a.max(b) <= from + 1e-9 || a.min(b) >= to - 1e-9;
    !apart(a.x, b.x, bar.x, bar.right()) && !apart(a.y, b.y, bar.y, bar.bottom())
}

proptest! {
    #[test]
    fn cap_gantt_view__links_join_the_right_ends_and_avoid_their_own_bars(
        kind in prop::sample::select(KINDS.to_vec()),
        x in prop::array::uniform2(-3_000.0..3_000.0),
        near in any::<bool>(),
        width in prop::array::uniform2(3.0..400.0),
        rows in (0..40i32, 1..20i32, any::<bool>()),
        metrics in prop::sample::select(vec![Metrics::COMPACT, Metrics::COMFORTABLE]),
    ) {
        let (upper, distance, down) = rows;
        let (a, b) = if down { (upper, upper + distance) } else { (upper + distance, upper) };
        let bar = |x: f64, width: f64, row: i32| Rect {
            x,
            y: f64::from(row) * metrics.row_height + (metrics.row_height - metrics.bar_height) / 2.0,
            width,
            height: metrics.bar_height,
        };
        // Often almost touching, where there is little room for the line.
        let to_x = if near { x[0] + width[0] + x[1] / 100.0 } else { x[1] };
        let (from, to) = (bar(x[0], width[0], a), bar(to_x, width[1], b));
        let (from_end, to_end) = ends(kind);
        let (start, finish) = (port(from, from_end), port(to, to_end));
        let route = route(start, finish, &metrics);

        prop_assert_eq!(route.start(), start.at);
        prop_assert_eq!(route.tip(), finish.at);
        let mut points = route.points().to_vec();
        points.push(route.tip());
        for piece in points.windows(2) {
            let (a, b) = (piece[0], piece[1]);
            prop_assert!(a.x == b.x || a.y == b.y, "slanted: {a:?} {b:?}");
            prop_assert!(!crosses(a, b, from), "crosses the predecessor: {points:?}");
            prop_assert!(!crosses(a, b, to), "crosses the successor: {points:?}");
        }
        // The arrow points at the bar from outside.
        let outside = |x: f64| if to_end == End::Start { x < to.x } else { x > to.right() };
        prop_assert!(outside(route.arrow[1].x) && outside(route.arrow[2].x));
    }

    /// Whatever the zoom, each bar can be moved, resized and linked, in this order outwards.
    #[test]
    fn every_part_of_a_bar_can_be_hit(pixels_per_day in 0.2..96.0, length in 1..28i8) {
        let schedule = planned((2, 1), (2, length));
        let plan = plan(vec![task(1, "Survey", schedule)], Vec::new());
        let mut screen = Screen::new(plan);
        let start = f64::from(timeline::day_number(day(2, 1)));
        screen.scale = Scale::new(pixels_per_day, start, 300.0);
        screen.view.width = 4_000.0;
        screen.draw(None);
        let bar = screen.scene.bars.iter().find(|b| b.task().is_some()).unwrap();
        let hit = |x: f64| {
            let at = Point { x, y: bar.rect.middle() };
            hit_test(&screen.scene, &screen.rows, screen.view, &METRICS, at)
        };
        let part = |hit: Hit| match hit {
            Hit::Handle { end: End::Start, .. } => 0,
            Hit::Edge { end: End::Start, .. } => 1,
            Hit::Bar { .. } => 2,
            Hit::Edge { end: End::Finish, .. } => 3,
            Hit::Handle { end: End::Finish, .. } => 4,
            _ => 9,
        };
        let (from, to) = (bar.handles[0].unwrap().x, bar.handles[1].unwrap().x);
        let steps = ((to - from) * 4.0) as i32;
        let parts: Vec<i32> = (0..=steps).map(|i| part(hit(from + f64::from(i) / 4.0))).collect();
        prop_assert!(parts.is_sorted(), "{parts:?}");
        for (wanted, least) in [(0, 4.0), (1, 5.5), (2, 13.5), (3, 5.5), (4, 4.0)] {
            let width = parts.iter().filter(|p| **p == wanted).count() as f64 / 4.0;
            prop_assert!(width >= least, "part {wanted} is {width} wide");
        }
        prop_assert!(bar.label.x > to + METRICS.handle_radius);
    }
}

#[test]
fn hits_find_links_rows_and_nothing() {
    let screen = screen();
    let hit = |x: f64, y: f64| {
        hit_test(&screen.scene, &screen.rows, screen.view, &METRICS, Point { x, y })
    };
    let first = screen.scene.links.iter().find(|l| l.link.0 == 1).unwrap();
    let bend = first.route.points()[1];
    assert_eq!(hit(bend.x + 3.0, bend.y + 14.0), Hit::Link(first.link));
    assert_eq!(hit(700.0, 14.0), Hit::Row(0));
    assert_eq!(hit(700.0, 390.0), Hit::Empty);
    assert!(matches!(hit(100.0, 14.0), Hit::Bar { item: Item::Folder(_), .. }));
    // A milestone can be moved and linked, not resized.
    let diamond = screen.scene.bars.iter().find(|b| b.kind == BarKind::Milestone).unwrap();
    let (left, right) = (diamond.rect.x, diamond.rect.right());
    let y = diamond.rect.middle();
    assert!(matches!(hit(left + 1.0, y), Hit::Bar { .. }));
    assert!(matches!(hit(right - 1.0, y), Hit::Bar { .. }));
    assert_eq!(diamond.handles[0], None);
    assert!(matches!(hit(right + 8.0, y), Hit::Handle { end: End::Finish, .. }));
}

#[test]
fn an_empty_plan_has_an_empty_scene() {
    let plan = plan(Vec::new(), Vec::new());
    let mut screen = Screen::new(plan);
    screen.view = Viewport::default();
    screen.rows.collapse_all();
    let scene = layout(&screen.rows, screen.scale, screen.view, &METRICS, TODAY, None);
    assert!(scene.bars.is_empty() && scene.links.is_empty());
}
