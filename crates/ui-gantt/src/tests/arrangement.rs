//! What a saved view keeps of the chart.

use adw::prelude::*;
use demo::DemoBackend;
use demo::known::{folders, tasks};
use gtk::gdk::ModifierType;
use gtk::glib;
use serde_json::json;
use timeline::Zoom;
use ui_kit::View;

use super::stage::{Stage, on_stage};

/// Another look than the usual one, with a closed row.
fn change(stage: &Stage) {
    let gantt = &stage.gantt;
    gantt.set_split(333.4);
    gantt.change_layout(|layout| layout.columns = [true, false, true, false]);
    gantt.toggle_critical();
    gantt.zoom_by(Zoom::Months.pixels_per_day() * 1.1 / stage.day(), 100.0);
    let parent = {
        let chart = gantt.chart.borrow();
        chart.rows.as_slice().iter().position(|row| row.expandable).expect("a row to close")
    };
    gantt.fold(parent, true);
    stage.rest();
}

/// As it is read again after a restart.
fn stored(arrangement: &serde_json::Value) -> serde_json::Value {
    serde_json::from_str(&arrangement.to_string()).expect("it is JSON")
}

fn shown(stage: &Stage) -> (usize, f64, [bool; 4], bool, String) {
    let chart = stage.gantt.chart.borrow();
    let columns = chart.layout.columns;
    let zoom = stage.gantt.zoom.label().unwrap_or_default().to_string();
    (chart.rows.len(), chart.frame.split, columns, chart.critical().is_some(), zoom)
}

#[test]
fn cap_saved_views__persist_the_look_of_the_gantt() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        let usual = gantt.arrangement().expect("the layout was read");
        let before = shown(&stage);
        change(&stage);
        let (saved, look) = (stored(&gantt.arrangement().unwrap()), shown(&stage));
        assert_ne!(look, before);

        // Where the timeline is scrolled to is not part of it.
        let there = stage.gantt.chart.borrow().scale.scroll_by(500.0);
        gantt.place(Some(there));
        assert_eq!(gantt.arrangement().unwrap(), saved);

        gantt.arrange(&stored(&usual));
        stage.rest();
        assert_eq!((shown(&stage), gantt.arrangement().unwrap()), (before, usual));
        assert!(!gantt.critical.is_active());
        gantt.arrange(&saved);
        stage.rest();
        assert_eq!((shown(&stage), gantt.arrangement().unwrap()), (look, saved));
        assert!(gantt.critical.is_active());
        let columns = ["assignee", "start", "due", "days"].map(|column| {
            let state = menu_state(&stage, &format!("column-{column}"));
            state.and_then(|state| state.get::<bool>()).expect("a check mark")
        });
        assert_eq!(columns, [true, false, true, false], "the menu shows it too");
    });
}

#[test]
fn cap_filter_search__filter_opens_collapsed_rows_that_hold_a_match() {
    on_stage(|| {
        let stage = Stage::new();
        let gantt = &stage.gantt;
        let titles = || {
            let chart = gantt.chart.borrow();
            let rows = chart.rows.as_slice().iter().filter_map(|row| row.task());
            rows.map(|id| chart.plan.task(id).unwrap().title.clone()).collect::<Vec<_>>()
        };
        let search = |text: &str| {
            gantt.context.options.update(|settings| settings.filter.text = text.to_owned());
            stage.rest();
        };
        gantt.fold_all(true);
        stage.rest();
        let (collapsed, unfiltered) = (titles(), stored(&gantt.arrangement().unwrap()));
        let wanted = "Depth filter tuning".to_owned();
        assert!(!collapsed.contains(&wanted));
        search("depth filter");
        assert!(titles().contains(&wanted), "{:?}", titles());
        assert_eq!(gantt.arrangement().unwrap(), unfiltered, "a filter is no other look");

        // A saved view keeps what was closed meanwhile.
        gantt.fold(0, true);
        stage.rest();
        let (closed, saved) = (titles(), stored(&gantt.arrangement().unwrap()));
        assert!(!closed.contains(&wanted) && saved != unfiltered);
        let filtered = gantt.context.options.get();
        search("");
        assert_eq!((titles(), gantt.arrangement().unwrap()), (collapsed, unfiltered));
        gantt.fold_all(false);
        stage.rest();
        // The arrangement comes first, and the filter after it.
        gantt.arrange(&saved);
        stage.rest();
        assert_eq!(gantt.arrangement().unwrap(), saved);
        gantt.context.options.set(filtered);
        stage.rest();
        assert_eq!((titles(), gantt.arrangement().unwrap()), (closed, saved));
        search("depth");
        assert!(titles().contains(&wanted), "{:?}", titles());
    });
}

fn menu_state(stage: &Stage, action: &str) -> Option<glib::Variant> {
    stage.gantt.actions.action_state(action)
}

#[test]
fn cap_saved_views__persist_a_gantt_that_was_not_open_yet() {
    on_stage(|| {
        let stage = Stage::new();
        change(&stage);
        let (saved, look) = (stored(&stage.gantt.arrangement().unwrap()), shown(&stage));
        // What is remembered on this computer is something else.
        stage.gantt.set_split(500.0);
        stage.wait(900);

        // The view is arranged as soon as it is built, before it knows its tasks or its layout.
        let again = Stage::prepared(stage.backend.clone(), folders::HARBOR_DRONE, |gantt| {
            assert_eq!(gantt.arrangement(), None, "nobody knows yet how it will look");
            gantt.arrange(&saved);
            assert_eq!(gantt.arrangement().as_ref(), Some(&saved));
        });
        assert_eq!((shown(&again), again.gantt.arrangement().unwrap()), (look, saved));
    });
}

#[test]
fn an_arrangement_from_elsewhere_does_no_harm() {
    on_stage(|| {
        let stage = Stage::with(DemoBackend::new(), folders::HARBOR_DRONE);
        let gantt = &stage.gantt;
        let before = gantt.arrangement().unwrap();
        for broken in [json!(null), json!(7), json!({ "columns": "all" })] {
            gantt.arrange(&broken);
            assert_eq!(gantt.arrangement().unwrap(), before, "{broken}");
        }
        let absurd = json!({ "split": -7.0, "pixels_per_day": 1e300, "of a later version": 1 });
        gantt.arrange(&absurd);
        stage.rest();
        let chart = gantt.chart.borrow();
        assert_eq!(chart.scale.pixels_per_day(), timeline::Scale::MAX_PIXELS_PER_DAY);
        assert!(chart.frame.split >= 100.0);
        drop(chart);
        // What is missing is as usual.
        gantt.arrange(&json!({}));
        gantt.select_row(0, ModifierType::empty());
        assert!(gantt.place_of(tasks::PROTOTYPE_FRAME).is_some());
    });
}
