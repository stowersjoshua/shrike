//! How long a frame takes. Run it in release:
//!
//! `cargo nextest run -p ui-gantt --release --run-ignored only --no-capture`

use std::fmt::Write;
use std::time::{Duration, Instant};

use demo::known::folders;
use demo::{Clock, DataSet, DemoBackend, Options};
use gtk::prelude::*;
use model::{Link, LinkId, LinkKind, Schedule, TaskId};
use timeline::{Input, Zoom};

use super::spoken::Keyboard;
use super::stage::{Stage, on_stage, on_stage_with_readers};
use crate::canvas::Layer;
use crate::draw;

const TASKS: usize = 5_000;
const LINKS: usize = 3_000;
const FRAMES: usize = 600;
/// A window on a large monitor.
const SIZE: (f64, f64) = (1920.0, 1080.0);
const LIMIT: Duration = Duration::from_millis(2);
/// One frame of a 360 Hz screen.
const SEVERAL_LIMIT: Duration = Duration::from_micros(2_700);
const SEVERAL: usize = 200;

#[test]
#[ignore = "a measurement; run it in release"]
fn frames_of_a_large_plan_are_fast() {
    on_stage(|| {
        let clock = Clock::fixed();
        let mut data = DataSet::with_generated(&clock, TASKS);
        add_links(&mut data);
        let before = memory();
        let start = Instant::now();
        let backend = DemoBackend::with(data, clock, Options::default());
        let created = start.elapsed();
        let start = Instant::now();
        let stage = Stage::with(backend, folders::GENERATED);
        let opened = start.elapsed();
        stage.gantt.context.options.update(|settings| settings.show_completed = true);
        let mut report = String::new();
        let _never_fails = writeln!(
            report,
            "backend {created:.1?}, from an empty window to rest {opened:.1?}, \
             memory +{:.0} MiB",
            memory() - before
        );
        {
            let chart = stage.gantt.chart.borrow();
            let tasks = chart.plan.tasks().len();
            assert!(tasks >= TASKS, "{tasks} tasks");
            assert!(chart.rows.len() >= TASKS, "{} rows", chart.rows.len());
            let links = chart.plan.links().len();
            assert!(links >= LINKS, "{links} links");
        }
        build(&stage, &mut report);
        stage.gantt.chart.borrow_mut().set_size(SIZE.0, SIZE.1);

        let mut slow = Vec::new();
        let mut check = |name: &str, times: Vec<Duration>, report: &mut String| {
            let limit = if name.contains("selected") { SEVERAL_LIMIT } else { LIMIT };
            let (median, most, worst) = summary(times);
            let _never_fails = writeln!(
                report,
                "{name:<32} median {median:>8.1?}  99 % {most:>8.1?}  worst {worst:>8.1?}"
            );
            if median > limit {
                slow.push(name.to_owned());
            }
        };
        for critical in [false, true] {
            stage.gantt.chart.borrow_mut().set_critical(critical);
            let path = if critical { ", critical path" } else { "" };
            for zoom in [Zoom::Days, Zoom::Weeks, Zoom::Months, Zoom::Years] {
                let name = format!("scroll down, {}{path}", zoom.name().to_lowercase());
                check(&name, scroll(&stage, zoom, -10.0, (0.0, 90.0)), &mut report);
            }
            let name = format!("scroll across, weeks{path}");
            check(&name, scroll(&stage, Zoom::Weeks, -300.0, (40.0, 0.0)), &mut report);
            // Every row has a pointer to its bar.
            let name = format!("scroll down, all out of view{path}");
            check(&name, scroll(&stage, Zoom::Weeks, 4_000.0, (0.0, 90.0)), &mut report);
            let signposts = stage.gantt.chart.borrow().scene().signposts.len();
            assert!(signposts > 20, "only {signposts} pointers");
        }
        check("zoom around the pointer", zoom(&stage), &mut report);
        check("hover", hover(&stage), &mut report);
        check("drag a bar", drag(&stage, 1, 9.0), &mut report);
        // A whole day with each frame, so that nothing of the last one can be used again.
        check("drag 200 selected bars", drag(&stage, SEVERAL, 16.0), &mut report);
        println!("{report}");
        assert!(slow.is_empty(), "too slow for most frames: {slow:?}");
    });
}

fn build(stage: &Stage, report: &mut String) {
    let data = &stage.gantt.context.data;
    let start = Instant::now();
    let plan = timeline::Plan::new((*data.tasks()).clone(), data.catalog());
    let planned = start.elapsed();
    let start = Instant::now();
    let mut chart = crate::chart::Chart::new(plan, data.clock().today());
    let zone = data.clock().now().time_zone().clone();
    chart.refresh(data.scope().unwrap(), &stage.gantt.context.options.get(), &zone);
    let listed = start.elapsed();
    let start = Instant::now();
    chart.set_critical(true);
    let path = start.elapsed();
    let _never_fails =
        writeln!(report, "plan {planned:.1?}, rows {listed:.1?}, critical path {path:.1?}");
}

/// Draws layers the way a frame does.
fn draw_layers(stage: &Stage, layers: &[Layer]) {
    let gantt = &stage.gantt;
    let chart = gantt.chart.borrow();
    let marks = gantt.marks.borrow();
    for layer in layers {
        let snapshot = gtk::Snapshot::new();
        draw::layer(*layer, &gantt.pen(&snapshot, chart.density), &chart, &marks);
        std::hint::black_box(snapshot.to_node());
    }
}

/// Everything moves with each frame, so all of it is laid out and drawn again. Begins so many days
/// after today.
fn scroll(stage: &Stage, zoom: Zoom, days: f64, (across, down): (f64, f64)) -> Vec<Duration> {
    {
        let mut chart = stage.gantt.chart.borrow_mut();
        let today = f64::from(timeline::day_number(chart.today));
        chart.set_scale(timeline::Scale::new(zoom.pixels_per_day(), today + days, 0.0));
        chart.set_scroll(if across > 0.0 { 20_000.0 } else { 0.0 });
    }
    // The first frame has to make all texts; a view that opens has the time for it.
    draw_layers(stage, &Layer::ALL);
    frames(|_| {
        {
            let mut chart = stage.gantt.chart.borrow_mut();
            let (scale, scroll) = (chart.scale.scroll_by(across), chart.scroll + down);
            chart.set_scale(scale);
            chart.set_scroll(scroll);
        }
        draw_layers(stage, &Layer::ALL);
    })
}

fn zoom(stage: &Stage) -> Vec<Duration> {
    frames(|frame| {
        {
            let mut chart = stage.gantt.chart.borrow_mut();
            let factor = if frame % 200 < 100 { 1.02 } else { 1.0 / 1.02 };
            let scale = chart.scale.zoom_by(factor, 700.0);
            chart.set_scale(scale);
            chart.set_range();
        }
        draw_layers(stage, &Layer::ALL);
    })
}

fn hover(stage: &Stage) -> Vec<Duration> {
    frames(|frame| {
        let y = 60.0 + (frame % 90) as f64 * 11.0;
        stage.hover((900.0 + (frame % 40) as f64 * 13.0, y));
        draw_layers(stage, &[Layer::Tint, Layer::Front]);
    })
}

/// Drags the task with the most links across the timeline, together with others around it.
fn drag(stage: &Stage, count: usize, step: f64) -> Vec<Duration> {
    let row = {
        let chart = stage.gantt.chart.borrow();
        let ends = |link: &Link| [link.predecessor, link.successor];
        let mut counts = std::collections::HashMap::<TaskId, usize>::new();
        for task in chart.plan.links().iter().flat_map(ends) {
            *counts.entry(task).or_default() += 1;
        }
        let row = |task: TaskId| chart.rows.rows_of(task).next();
        let most = counts.into_iter().filter_map(|(task, n)| Some((n, row(task)?))).max();
        most.unwrap().1
    };
    let at = {
        let mut chart = stage.gantt.chart.borrow_mut();
        let days = chart.row(row).unwrap().span.unwrap().days();
        chart.set_scale(timeline::Scale::new(16.0, f64::from(days.start), 700.0));
        chart.reveal_row(row);
        let scene = chart.scene();
        let bar = scene.bars.iter().find(|bar| bar.row == row).unwrap();
        timeline::Point { x: bar.rect.x + bar.rect.width / 2.0, y: bar.rect.middle() }
    };
    if count > 1 {
        let chart = stage.gantt.chart.borrow();
        // Every other row, so that the rows in view cannot be painted in one piece.
        let first = row.saturating_sub(count) & !1 | row & 1;
        let rows = chart.rows.as_slice()[first..].iter().step_by(2);
        let mut seen = std::collections::HashSet::new();
        let dated =
            |id: &TaskId| chart.plan.task(*id).is_some_and(|task| task.schedule.span().is_some());
        let chosen = rows.filter_map(timeline::Row::task).filter(dated);
        let chosen = chosen.filter(|id| seen.insert(*id)).take(count).collect();
        stage.gantt.marks.borrow_mut().selected = chosen;
        assert_eq!(stage.gantt.marks.borrow().selected.len(), count);
    }
    let act = |input| {
        let marks = stage.gantt.marks.borrow();
        let _reaction = stage.gantt.chart.borrow_mut().handle(input, &marks.selected);
    };
    act(Input::Motion { at, shift: false });
    act(Input::Press { at, shift: false });
    let times = frames(|frame| {
        let way = 8.0 + (frame % 60) as f64 * step;
        let at = timeline::Point { x: at.x + way, y: at.y };
        act(Input::Motion { at, shift: count == 1 && frame > FRAMES / 2 });
        draw_layers(stage, &[Layer::Front]);
    });
    let moved = stage.gantt.chart.borrow().preview().map_or(0, |preview| preview.selected());
    assert_eq!(moved, count, "all of them moved");
    act(Input::Escape);
    times
}

fn frames(mut frame: impl FnMut(usize)) -> Vec<Duration> {
    let time = |at| {
        let start = Instant::now();
        frame(at);
        start.elapsed()
    };
    (0..FRAMES).map(time).collect()
}

fn summary(mut times: Vec<Duration>) -> (Duration, Duration, Duration) {
    times.sort_unstable();
    let at = |percent: usize| times[(times.len() * percent / 100).min(times.len() - 1)];
    (at(50), at(99), at(100))
}

/// The generated plan has about 2,000 links. Adds more between groups, which are long ones.
fn add_links(data: &mut DataSet) {
    let generated = |id: TaskId| id.0 >= 100_000;
    let planned: Vec<TaskId> = data
        .records
        .iter()
        .filter(|r| matches!(r.task.schedule, Schedule::Planned { .. }) && generated(r.task.id))
        .map(|r| r.task.id)
        .collect();
    let have = data.links.iter().filter(|link| generated(link.successor)).count();
    let missing = (LINKS + 100).saturating_sub(have);
    let step = planned.len() / missing.max(1);
    for n in 0..missing {
        let (from, to) = (planned[n * step], planned.get(n * step + 25));
        let Some(to) = to else { break };
        data.links.push(Link {
            id: LinkId(9_000_000 + n as i64),
            predecessor: from,
            successor: *to,
            kind: LinkKind::FinishToStart,
            lag: 0,
        });
    }
}

/// Memory of this process in MiB.
fn memory() -> f64 {
    let pages = std::fs::read_to_string("/proc/self/statm").unwrap();
    let pages: f64 = pages.split(' ').nth(1).unwrap().parse().unwrap();
    pages * 4096.0 / 1024.0 / 1024.0
}

/// What the rows for screen readers cost, next to a widget for each row instead. With the bus
/// that such programs use, because without it GTK skips the work.
#[test]
#[ignore = "a measurement; run it in release"]
fn rows_for_screen_readers_are_cheap() {
    on_stage_with_readers(|| {
        let stage = Stage::generated(TASKS);
        stage.gantt.chart.borrow_mut().set_size(SIZE.0, SIZE.1);
        let _keyboard = Keyboard::plug_in(&stage);
        stage.wait(300);
        let gantt = &stage.gantt;
        let mut report = String::new();
        let mut check = |name: &str, times: Vec<Duration>| {
            let (median, most, worst) = summary(times);
            let _never_fails = writeln!(
                report,
                "{name:<40} median {median:>8.1?}  99 % {most:>8.1?}  worst {worst:>8.1?}"
            );
            median
        };
        let scroll = |frame: usize| {
            let mut chart = gantt.chart.borrow_mut();
            chart.set_scroll((frame % 400) as f64 * 90.0);
        };
        let idle = frames(|frame| {
            scroll(frame);
            gantt.canvas.outdated_rows();
        });
        let idle = check("scroll, nobody asks", idle);
        let key = frames(|frame| {
            let row = gantt.chart.borrow().row(frame).map(|row| row.id);
            gantt.marks.borrow_mut().cursor = row;
            gantt.speak_cursor();
        });
        check("next row by key, nobody asks", key);
        let asked = frames(|frame| {
            scroll(frame);
            gantt.canvas.outdated_rows();
            let mut next = gantt.canvas.list().first_accessible_child();
            while let Some(row) = next.and_downcast::<crate::spoken::SpokenRow>() {
                next = row.next_accessible_sibling();
            }
        });
        let rows = gantt.canvas.rows().len();
        let asked = check(&format!("scroll, somebody reads all {rows} rows"), asked);

        // The least that a widget needs: a name, a place, and a new one for each new row.
        let place = gtk::Fixed::new();
        let window = gtk::Window::builder().child(&place).build();
        window.present();
        stage.wait(200);
        let mut widgets = std::collections::VecDeque::<gtk::Box>::new();
        let widget = frames(|frame| {
            for new in 0..3 {
                let widget = gtk::Box::builder()
                    .accessible_role(gtk::AccessibleRole::TreeItem)
                    .width_request(1900)
                    .height_request(28)
                    .build();
                let label = format!("Row {frame} {new}, January 4 to 8, 5 days");
                widget.update_property(&[gtk::accessible::Property::Label(&label)]);
                place.put(&widget, 0.0, 0.0);
                widgets.push_back(widget);
            }
            while widgets.len() > rows {
                place.remove(&widgets.pop_front().unwrap());
            }
            for (at, widget) in widgets.iter().enumerate() {
                place.move_(widget, 0.0, at as f64 * 28.0);
            }
            let (_, wanted, _, _) = place.measure(gtk::Orientation::Vertical, -1);
            place.allocate(1920, wanted.max(1080), -1, None);
        });
        check(&format!("scroll, a widget for each of {rows}"), widget);
        println!("{report}");
        assert!(idle < Duration::from_micros(50), "scrolling pays for nobody: {idle:?}");
        assert!(asked < LIMIT, "a screen reader slows scrolling down: {asked:?}");
    });
}
