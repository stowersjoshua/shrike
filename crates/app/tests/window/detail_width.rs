//! The room that the detail pane takes: its border is dragged or moved by keys, and it can fill the
//! window.

use demo::known::{folders, tasks};
use gtk::prelude::*;
use ui_kit::ViewKind;

use crate::stage::{Desktop, Failure, LEFT, Look, Stage, bounds, play};
use crate::widths::{all_fits, is_in};

/// What the content needs beside the pane, and the least width of the pane.
const CONTENT: f32 = 320.0;
const LEAST: f32 = 340.0;
const USUAL: f32 = 372.0;

/// The table with a task beside it.
async fn with_task(stage: Stage) -> Result<Stage, Failure> {
    stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
    stage.window.context().selection.select_only(tasks::SHORELINE_DRIFT);
    stage.until("the table has the focus", || is_in(&stage, "table")).await?;
    stage.key("f9").await?;
    stage.until("the task is open", || stage.named("detail-status").is_some()).await?;
    Ok(stage)
}

async fn open(desktop: &Desktop) -> Result<Stage, Failure> {
    with_task(desktop.open(None).await?).await
}

fn width(stage: &Stage, name: &str) -> f32 {
    stage.named(name).and_then(|widget| bounds(&widget)).map_or(0.0, |at| at.width())
}

async fn has_width(stage: &Stage, wanted: f32) -> Result<(), Failure> {
    let is = || width(stage, "detail");
    let done = || (is() - wanted).abs() < 1.5;
    if stage.until("the pane has its width", done).await.is_err() {
        return Err(format!("the pane has {} and not {wanted}", is()).into());
    }
    all_fits(stage, &format!("a pane of {wanted}"))
}

/// Takes the border at its middle and moves it in steps, as a hand would.
async fn drag(stage: &Stage, by: f64) -> Result<(), Failure> {
    let border = stage.named("detail-border").and_then(|border| bounds(&border));
    let at = border.ok_or("no border")?.center();
    let (x, y) = (f64::from(at.x()), f64::from(at.y()));
    stage.point(|input| input.move_to((x, y))).await?;
    stage.point(|input| input.button(LEFT, true)).await?;
    for step in 1..=5 {
        stage.point(|input| input.move_to((x + by * f64::from(step) / 5.0, y))).await?;
    }
    stage.point(|input| input.button(LEFT, false)).await
}

#[test]
fn cap_task_detail__width_is_dragged_and_kept() {
    play(
        "detail_width::cap_task_detail__width_is_dragged_and_kept",
        &[Look { size: (1440, 900), ..Look::default() }],
        async |_, desktop| {
            let stage = open(&desktop).await?;
            has_width(&stage, USUAL).await?;
            drag(&stage, -200.0).await?;
            has_width(&stage, USUAL + 200.0).await?;
            drag(&stage, 80.0).await?;
            has_width(&stage, USUAL + 120.0).await?;

            // Closed and opened again, and after a restart.
            stage.key("f9").await?;
            stage.key("f9").await?;
            has_width(&stage, USUAL + 120.0).await?;
            stage.window.let_go();
            ui_kit::all_saved().await?;
            let demo = stage.demo.clone();
            stage.window.window().destroy();
            let stage = with_task(desktop.open_with(None, demo).await?).await?;
            has_width(&stage, USUAL + 120.0).await?;

            // As far as there is room, and not narrower than what is in it.
            let both =
                width(&stage, "detail") + bounds(&content(&stage)?).ok_or("no place")?.width();
            drag(&stage, -900.0).await?;
            has_width(&stage, both - CONTENT).await?;
            drag(&stage, 1000.0).await?;
            has_width(&stage, LEAST).await?;

            let border = stage.named("detail-border").and_then(|border| bounds(&border));
            let at = border.ok_or("no border")?.center();
            stage.point(|input| input.move_to((at.x().into(), at.y().into()))).await?;
            for _ in 0..2 {
                stage
                    .point(|input| {
                        input.button(LEFT, true)?;
                        input.button(LEFT, false)
                    })
                    .await?;
            }
            has_width(&stage, USUAL).await
        },
    );
}

/// What the pane is beside of.
fn content(stage: &Stage) -> Result<gtk::Widget, Failure> {
    let pane = stage.named("detail").ok_or("no pane")?;
    let split = pane.ancestor(adw::OverlaySplitView::static_type());
    let split = split.and_downcast::<adw::OverlaySplitView>().ok_or("no split")?;
    Ok(split.content().ok_or("no content")?)
}

#[test]
fn cap_task_detail__width_is_moved_by_keys_at_any_size_of_the_window() {
    let name = "detail_width::cap_task_detail__width_is_moved_by_keys_at_any_size_of_the_window";
    play(name, &[Look { size: (1440, 900), ..Look::default() }], async |_, desktop| {
        let mut stage = open(&desktop).await?;
        stage.key("shift+alt+Left").await?;
        stage.key("shift+alt+Left").await?;
        has_width(&stage, USUAL + 120.0).await?;
        stage.key("shift+alt+Right").await?;
        has_width(&stage, USUAL + 60.0).await?;

        // Over the content, all of a narrow window, and as before.
        stage.resize((1000, 800)).await?;
        has_width(&stage, USUAL + 60.0).await?;
        stage.resize((360, 640)).await?;
        has_width(&stage, 360.0).await?;
        assert!(stage.named("detail-border").is_none(), "there is nothing to drag");
        assert!(stage.named("fill-detail").is_none(), "it fills the window already");
        stage.key("shift+alt+Left").await?;
        stage.resize((1440, 900)).await?;
        has_width(&stage, USUAL + 60.0).await
    });
}

#[test]
fn cap_task_detail__width_can_be_all_of_the_window() {
    let name = "detail_width::cap_task_detail__width_can_be_all_of_the_window";
    let looks = [(1440, 900), (1000, 800)].map(|size| Look { size, ..Look::default() });
    play(name, &looks, async |run, desktop| {
        let mut stage = open(&desktop).await?;
        let size = stage.size;
        // Without the sidebar, which stays.
        let all = size.0 as f32 - width(&stage, "sidebar");
        for back in ["ctrl+f9", "escape"] {
            stage.key("ctrl+f9").await?;
            has_width(&stage, all).await?;
            assert!(is_in(&stage, "detail"), "the keyboard is in the task");
            // Also after the window was narrow in between.
            stage.resize((360, 640)).await?;
            stage.resize(size).await?;
            has_width(&stage, all).await?;
            stage.key(back).await?;
            has_width(&stage, USUAL).await?;
        }

        // Closing the pane and opening a page show the content again.
        stage.key("ctrl+f9").await?;
        stage.key("f9").await?;
        stage.until("the table is back", || is_in(&stage, "table")).await?;
        stage.key("f9").await?;
        has_width(&stage, USUAL).await?;
        stage.key("ctrl+f9").await?;
        stage.key("ctrl+4").await?;
        has_width(&stage, USUAL).await?;
        if run == 0 {
            stage.until("the timeline has the focus", || is_in(&stage, "gantt")).await?;
        }

        // From a view, with the pane closed.
        stage.key("f9").await?;
        if stage.named("detail").is_some() {
            stage.key("f9").await?;
        }
        stage.key("ctrl+f9").await?;
        has_width(&stage, all).await
    });
}

/// What a key does after the pane has filled the window, or while it does.
#[test]
fn cap_task_detail__width_keys_fit_what_is_seen() {
    let name = "detail_width::cap_task_detail__width_keys_fit_what_is_seen";
    play(name, &[Look { size: (1440, 900), ..Look::default() }], async |_, desktop| {
        let mut stage = open(&desktop).await?;
        stage.key("f9").await?;
        stage.key("ctrl+f9").await?;
        stage.key("escape").await?;
        stage.key("shift+alt+Left").await?;
        has_width(&stage, USUAL + 60.0).await?;

        // Escape also goes back from the sidebar.
        stage.key("ctrl+f9").await?;
        stage.key("f6").await?;
        stage.until("the sidebar has the focus", || is_in(&stage, "sidebar")).await?;
        stage.key("escape").await?;
        has_width(&stage, USUAL + 60.0).await?;

        // What is asked for in the view is seen.
        stage.key("ctrl+f9").await?;
        stage.key("ctrl+f").await?;
        has_width(&stage, USUAL + 60.0).await?;
        stage.until("the filter has the focus", || stage.has_focus_in("filter-bar")).await?;

        // The button that has the focus goes away in a narrow window.
        let fill = stage.named("fill-detail").ok_or("no button")?;
        fill.grab_focus();
        stage.key("space").await?;
        stage.resize((360, 640)).await?;
        assert!(is_in(&stage, "detail") && !fill.has_focus());
        let on_close = stage.named("close-detail").is_some_and(|close| close.has_focus());
        assert!(!on_close, "the next key must not close the task");
        // There is nothing to go back to, so Escape closes the task.
        stage.key("escape").await?;
        stage.until("the task is closed", || stage.named("detail").is_none()).await?;
        stage.key("f9").await?;
        stage.key("ctrl+f9").await?;
        stage.resize((1440, 900)).await?;
        has_width(&stage, USUAL + 60.0).await
    });
}

/// A width that was chosen in a large window is not lost in a small one.
#[test]
fn cap_task_detail__width_of_a_large_window_stays() {
    let name = "detail_width::cap_task_detail__width_of_a_large_window_stays";
    play(name, &[Look { size: (1920, 900), ..Look::default() }], async |_, desktop| {
        let mut stage = open(&desktop).await?;
        for _ in 0..10 {
            stage.key("shift+alt+Left").await?;
        }
        has_width(&stage, USUAL + 600.0).await?;
        stage.resize((1300, 900)).await?;
        let room = width(&stage, "detail");
        stage.key("shift+alt+Left").await?;
        has_width(&stage, room).await?;
        // Some of the view is in sight.
        stage.resize((900, 900)).await?;
        has_width(&stage, 540.0).await?;
        stage.key("shift+alt+Left").await?;
        stage.resize((1920, 900)).await?;
        has_width(&stage, USUAL + 600.0).await
    });
}
