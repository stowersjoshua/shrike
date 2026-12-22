//! What is on screen, and that it stays there.

use std::collections::HashSet;

use adw::prelude::*;
use demo::DemoBackend;
use demo::known::{folders, people, tasks};
use gtk::gdk::ModifierType;
use model::Edit;
use timeline::{Zoom, critical_path};
use ui_kit::View;

use super::stage::{Stage, on_stage};
use crate::canvas::Layer;

#[test]
fn cap_gantt_view__zoom_keeps_the_date_under_the_pointer() {
    on_stage(|| {
        let stage = Stage::new();
        let x = 900.0;
        stage.hover((x, 300.0));
        let gantt = &stage.gantt;
        let at = gantt.zoom_center();
        assert_eq!(at, x - gantt.chart.borrow().frame.split);
        let day = || gantt.chart.borrow().scale.day_at(at);
        let before = day();
        // In far enough to pass every step of the dates, and out again beyond the plan.
        for factor in [1.25; 12].into_iter().chain([0.8; 30]) {
            gantt.zoom_by(factor, gantt.zoom_center());
            stage.wait(1);
            let one_pixel = 1.0 / stage.day();
            let moved = (day() - before).abs();
            assert!(moved <= 2.0 * one_pixel, "{} pixels away", moved / one_pixel);
        }
    });
}

#[test]
fn cap_gantt_view__scale_lays_out_only_visible_rows() {
    on_stage(|| {
        let stage = Stage::generated(5_000);
        stage.gantt.context.options.update(|settings| settings.show_completed = true);
        stage.rest();
        let chart = stage.gantt.chart.borrow();
        assert!(chart.rows.len() >= 5_000, "{} rows", chart.rows.len());
        let visible = (chart.frame.view().1 / chart.metrics.row_height).ceil() as usize + 1;
        let scene = chart.scene();
        assert!(scene.rows.len() <= visible, "{:?} of {visible}", scene.rows);
        assert!(scene.bars.len() <= visible, "{} bars", scene.bars.len());
    });
}

#[test]
fn a_hover_redraws_two_light_layers() {
    on_stage(|| {
        let stage = Stage::new();
        let (x, y) = stage.bar(tasks::PROTOTYPE_FRAME);
        stage.hover((x, y - 60.0));
        let layers = stage.redrawn(|| stage.hover((x, y)));
        assert_eq!(layers, [Layer::Tint, Layer::Front]);
    });
}

#[test]
fn a_change_by_somebody_else_does_not_move_what_is_on_screen() {
    on_stage(|| {
        let stage = Stage::with(DemoBackend::new(), folders::ESTUARY_MAPPER);
        let gantt = &stage.gantt;
        gantt.scroller.vadjustment().set_value(607.0);
        gantt.scroller.hadjustment().set_value(gantt.scroller.hadjustment().value() + 333.0);
        stage.rest();
        let top = |stage: &Stage| {
            let chart = stage.gantt.chart.borrow();
            let row = (chart.scroll / chart.metrics.row_height).floor() as usize;
            let rest = chart.scroll - row as f64 * chart.metrics.row_height;
            (chart.row(row).unwrap().id, rest, chart.scale.day_at(0.0))
        };
        let before = top(&stage);
        let (rows, above) = {
            let chart = gantt.chart.borrow();
            (chart.rows.len(), chart.rows.as_slice().iter().find_map(|row| row.task()).unwrap())
        };
        stage.backend.colleague(people::MARA, &Edit::DeleteTask(above)).unwrap();
        stage.until("a row is gone", |s| s.gantt.chart.borrow().rows.len() < rows);
        stage.rest();
        assert_eq!(top(&stage), before);
    });
}

#[test]
fn a_task_that_was_chosen_elsewhere_scrolls_into_view() {
    on_stage(|| {
        let stage = Stage::with(DemoBackend::new(), folders::ESTUARY_MAPPER);
        let gantt = &stage.gantt;
        let last = {
            let chart = gantt.chart.borrow();
            let rows = chart.rows.as_slice().iter().rev();
            // One that is inside another, so that it can be folded away.
            let mut planned =
                rows.filter(|row| row.span.is_some() && row.depth > 1).filter_map(|row| row.task());
            planned.next().unwrap()
        };
        gantt.fold_all(true);
        assert!(gantt.place_of(last).is_none());
        gantt.context.selection.select_only(last);
        stage.rest();
        let place = gantt.anchor(last).expect("it is on screen").1;
        assert!(gantt.chart.borrow().bar_of(last).is_some(), "{place:?} is its row, not its bar");
    });
}

#[test]
fn cap_critical_path__path_marks_the_tasks_without_float() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        assert!(gantt.chart.borrow().critical().is_none());
        gantt.toggle_critical();
        stage.rest();
        {
            let chart = gantt.chart.borrow();
            let shown: HashSet<_> = chart.critical().expect("it is on").tasks().collect();
            assert!(!shown.is_empty());
            assert_eq!(shown, critical_path(&chart.plan).tasks().collect());
        }
        // Another end date, another path.
        let later = Edit::DeleteTask(tasks::PILOT_REVIEW);
        stage.backend.colleague(people::MARA, &later).unwrap();
        stage.rest();
        {
            let chart = gantt.chart.borrow();
            let path = chart.critical().expect("it is still on");
            assert!(path.tasks().all(|task| chart.plan.task(task).is_some()));
            assert!(path.tasks().count() > 0);
        }
        gantt.toggle_critical();
        assert!(gantt.chart.borrow().critical().is_none());
    });
}

#[test]
fn the_layout_comes_back() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        gantt.set_split(333.0);
        gantt.change_layout(|layout| layout.columns[0] = false);
        gantt.toggle_critical();
        gantt.zoom_by(Zoom::Months.pixels_per_day() / stage.day(), 100.0);
        stage.wait(900);
        stage.window.close();

        let again = Stage::with(stage.backend.clone(), folders::HARBOR_DRONE);
        let chart = again.gantt.chart.borrow();
        assert_eq!(chart.frame.split, 333.0);
        assert!(!chart.layout.columns[0]);
        assert!(chart.critical().is_some());
        assert_eq!(chart.scale.zoom(), Zoom::Months);
    });
}

#[test]
fn control_and_shift_select_like_in_a_list() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        let selected = || gantt.context.selection.len();
        gantt.select_row(2, ModifierType::empty());
        assert_eq!(selected(), 1);
        gantt.select_row(5, ModifierType::SHIFT_MASK);
        assert_eq!(selected(), 4);
        gantt.select_row(3, ModifierType::CONTROL_MASK);
        assert_eq!(selected(), 3);
        gantt.select_row(8, ModifierType::empty());
        assert_eq!(selected(), 1);
    });
}
