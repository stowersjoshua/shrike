//! The pointers to bars that are out of view.

use demo::DemoBackend;
use demo::known::{folders, tasks};
use gtk::gdk::{Key, ModifierType};
use gtk::prelude::*;
use model::TaskId;
use timeline::{Item, Scale, Side, Zoom, day_number};
use ui_kit::paint::TextStyle;
use ui_kit::{View, describe};

use super::stage::{Stage, on_stage};
use crate::canvas::Layer;

/// Shows the dates from so many days after today on.
fn go(stage: &Stage, zoom: Zoom, days: i32) {
    let from = day_number(stage.gantt.chart.borrow().today) + days;
    stage.gantt.place(Some(Scale::new(zoom.pixels_per_day(), f64::from(from), 0.0)));
    stage.rest();
}

fn row_of(stage: &Stage, item: Item) -> usize {
    let chart = stage.gantt.chart.borrow();
    chart.rows.as_slice().iter().position(|row| row.item == item).expect("it has a row")
}

fn side_of(stage: &Stage, item: Item) -> Option<Side> {
    let row = row_of(stage, item);
    stage.gantt.chart.borrow().scene().signpost(row).map(|signpost| signpost.side)
}

/// The middle of the pointer in a row, on the canvas.
fn at(stage: &Stage, item: Item) -> (f64, f64) {
    let row = row_of(stage, item);
    let chart = stage.gantt.chart.borrow();
    let rect = chart.scene().signpost(row).expect("a pointer").rect;
    (chart.frame.split + rect.x + rect.width / 2.0, chart.frame.header + rect.middle())
}

fn click(stage: &Stage, at: (f64, f64)) {
    stage.press(at);
    stage.release(at);
}

/// Waits until the chart stands still, with this bar well inside of it.
fn arrives(stage: &Stage, task: TaskId) {
    stage.until("the chart has arrived", |s| s.gantt.goal.get().is_none());
    stage.rest();
    let chart = stage.gantt.chart.borrow();
    let bar = chart.bar_of(task).expect("the bar is in view");
    let (left, width) = (bar.x - chart.frame.split, chart.frame.view().0);
    assert!(left > 0.0 && left + bar.width < width, "{left} and {} of {width}", bar.width);
    let middle = left + bar.width / 2.0;
    assert!((middle - width / 2.0).abs() < 2.0, "{middle} is not the middle of {width}");
}

#[test]
fn cap_gantt_view__out_of_view_a_click_goes_to_the_bar_and_selects_nothing() {
    on_stage(|| {
        let stage = Stage::new();
        let selection = &stage.gantt.context.selection;
        selection.select_only(tasks::PROTOTYPE_FRAME);
        go(&stage, Zoom::Weeks, 200);
        let (task, item) = (tasks::SHORELINE_DRIFT, Item::Task(tasks::SHORELINE_DRIFT));
        assert_eq!(side_of(&stage, item), Some(Side::Before));
        let place = at(&stage, item);
        click(&stage, place);
        // The second click of a double click does not stop it or land on something else.
        click(&stage, place);
        arrives(&stage, task);
        assert_eq!(side_of(&stage, item), None);
        assert_eq!(selection.cursor(), Some(tasks::PROTOTYPE_FRAME));
        assert_eq!(selection.len(), 1);
        assert_eq!(stage.gantt.context.edits.can_undo(), None);

        go(&stage, Zoom::Weeks, -300);
        assert_eq!(side_of(&stage, item), Some(Side::After));
        click(&stage, at(&stage, item));
        arrives(&stage, task);
    });
}

#[test]
fn cap_gantt_view__out_of_view_a_long_bar_is_shown_from_its_start() {
    on_stage(|| {
        let stage = Stage::new();
        go(&stage, Zoom::Days, 300);
        let item = Item::Task(tasks::NAVIGATION);
        click(&stage, at(&stage, item));
        stage.until("the chart has arrived", |s| s.gantt.goal.get().is_none());
        let chart = stage.gantt.chart.borrow();
        let days = chart.row(row_of(&stage, item)).and_then(|row| row.span).expect("dates").days();
        let width = chart.frame.view().0;
        assert!(f64::from(days.end - days.start) * chart.scale.pixels_per_day() > width);
        let start = chart.scale.x_of(f64::from(days.start));
        assert!((0.0..60.0).contains(&start), "it starts at {start}");
    });
}

#[test]
fn cap_gantt_view__out_of_view_the_keyboard_goes_there_too() {
    on_stage(|| {
        let stage = Stage::new();
        let keys = stage.gantt.commands();
        let command = keys.iter().find(|command| command.id == "go-to-bar").expect("a command");
        assert_eq!(command.keys, ["g"], "this is what the shortcuts window lists");

        go(&stage, Zoom::Weeks, 200);
        stage.gantt.context.selection.select_only(tasks::SHORELINE_DRIFT);
        stage.rest();
        go(&stage, Zoom::Weeks, 200);
        stage.run("go-to-bar");
        arrives(&stage, tasks::SHORELINE_DRIFT);

        // A project is no task and cannot be selected, but it can have the cursor.
        let stage = Stage::with(DemoBackend::new(), folders::PROGRAMS);
        let item = Item::Folder(folders::HARBOR_DRONE);
        let row = row_of(&stage, item);
        stage.gantt.select_row(row, ModifierType::empty());
        go(&stage, Zoom::Quarters, 900);
        assert_eq!(side_of(&stage, item), Some(Side::Before));
        stage.run("go-to-bar");
        stage.until("the chart has arrived", |s| s.gantt.goal.get().is_none());
        assert_eq!(side_of(&stage, item), None);
    });
}

#[test]
fn cap_gantt_view__out_of_view_is_described_with_side_and_dates() {
    on_stage(|| {
        let stage = Stage::new();
        go(&stage, Zoom::Weeks, 200);
        let parts = describe::parts(&stage.gantt.canvas);
        let part =
            parts.iter().find(|p| p.kind == "signpost" && p.label == "Shoreline drift model");
        assert_eq!(part.expect("it is described").state, "before, Jan 14 → Jan 28");
    });
}

#[test]
fn a_hovered_pointer_redraws_no_bars_and_is_gone_during_a_drag() {
    on_stage(|| {
        let stage = Stage::new();
        go(&stage, Zoom::Days, -2);
        let after = Item::Task(tasks::PILOT_REVIEW);
        assert_eq!(side_of(&stage, after), Some(Side::After));
        let place = at(&stage, after);
        stage.hover((place.0 - 200.0, place.1));
        let layers = stage.redrawn(|| stage.hover(place));
        assert_eq!(layers, [Layer::Signposts, Layer::Front]);

        let bar = stage.bar(tasks::SHORELINE_DRIFT);
        let bar = (bar.0.clamp(500.0, 900.0), bar.1);
        stage.press(bar);
        let layers = stage.redrawn(|| stage.hover((bar.0 + 60.0, bar.1)));
        assert!(stage.gantt.chart.borrow().interaction.is_dragging());
        assert!(layers.contains(&Layer::Signposts), "they make room");
        // Only once, not for each step of the drag.
        let layers = stage.redrawn(|| stage.hover((bar.0 + 130.0, bar.1)));
        assert!(!layers.contains(&Layer::Signposts), "{layers:?}");
        assert!(stage.key(Key::Escape, ModifierType::empty()) || stage.gantt.cancel_drag());
        stage.release(bar);
    });
}

/// `timeline` does not know the font, so it estimates how wide a text is.
#[test]
fn cap_gantt_view__out_of_view_dates_fit_into_their_place_also_when_large() {
    on_stage(|| {
        let stage = Stage::with(DemoBackend::new(), folders::PROGRAMS);
        for scale in [1.0, 1.5, 2.0] {
            let settings = stage.gantt.canvas.settings();
            settings.set_gtk_xft_dpi((96.0 * 1024.0 * scale) as i32);
            stage.rest();
            let snapshot = gtk::Snapshot::new();
            let mut texts = std::collections::HashSet::new();
            for days in (-900..900).step_by(20) {
                go_quietly(&stage, days);
                let chart = stage.gantt.chart.borrow();
                let pen = stage.gantt.pen(&snapshot, chart.density);
                for signpost in &chart.scene().signposts {
                    if signpost.text.is_empty() {
                        continue;
                    }
                    let width =
                        pen.line(&signpost.text, TextStyle::Small, 0.0, pen.palette.dim).width;
                    let left = signpost.text_x(width);
                    let (from, to) = (signpost.rect.x, signpost.rect.right());
                    let text = &signpost.text;
                    assert!(left >= from + 2.0 && left + width <= to - 2.0, "{text} at {scale}");
                    texts.insert(text.clone());
                }
            }
            assert!(texts.len() > 10, "only {} texts at {scale}", texts.len());
        }
    });
}

fn go_quietly(stage: &Stage, days: i32) {
    let mut chart = stage.gantt.chart.borrow_mut();
    let from = f64::from(day_number(chart.today) + days);
    chart.set_scale(Scale::new(Zoom::Weeks.pixels_per_day(), from, 0.0));
}
