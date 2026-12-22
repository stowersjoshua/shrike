//! F6 goes around all panes that can be seen, and hiding a pane leaves the keyboard at a useful
//! place, also where one pane lies over another.

use demo::known::{folders, tasks};
use ui_kit::ViewKind;

use crate::stage::{Desktop, Failure, Look, Stage, play};
use crate::widths::is_in;

/// The table, with the focus in it and the cursor on a task.
async fn table(desktop: &Desktop) -> Result<Stage, Failure> {
    let stage = desktop.open(None).await?;
    stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
    stage.window.context().selection.select_only(tasks::SHORELINE_DRIFT);
    stage.until("the table has the focus", || is_in(&stage, "table")).await?;
    Ok(stage)
}

/// Presses the key once, and the focus has to be in this pane.
async fn goes_to(stage: &Stage, key: &str, pane: &str) -> Result<(), Failure> {
    stage.key(key).await?;
    stage.until(&format!("{key} goes to {pane}"), || is_in(stage, pane)).await
}

fn at(name: &str, size: (i32, i32), act: impl AsyncFn(Stage) -> Result<(), Failure> + 'static) {
    play(name, &[Look { size, ..Look::default() }], async move |_, desktop| {
        act(table(&desktop).await?).await
    });
}

#[test]
fn keys_go_around_three_panes() {
    at("panes::keys_go_around_three_panes", (1440, 900), async |stage| {
        stage.key("f9").await?;
        for _ in 0..2 {
            goes_to(&stage, "f6", "detail").await?;
            goes_to(&stage, "f6", "sidebar").await?;
            goes_to(&stage, "f6", "table").await?;
        }
        goes_to(&stage, "f6", "detail").await?;
        goes_to(&stage, "f6", "sidebar").await?;
        goes_to(&stage, "shift+f9", "table").await?;
        Ok(())
    });
}

/// The sidebar has a place of its own, and the task lies over the table.
#[test]
fn keys_skip_a_view_that_is_covered() {
    at("panes::keys_skip_a_view_that_is_covered", (1000, 800), async |stage| {
        goes_to(&stage, "f9", "detail").await?;
        for _ in 0..2 {
            goes_to(&stage, "f6", "sidebar").await?;
            goes_to(&stage, "f6", "detail").await?;
        }
        goes_to(&stage, "f6", "sidebar").await?;
        goes_to(&stage, "shift+f9", "detail").await?;
        goes_to(&stage, "f9", "table").await?;
        goes_to(&stage, "shift+f9", "table").await?;
        goes_to(&stage, "f6", "sidebar").await?;
        goes_to(&stage, "shift+f9", "table").await?;
        Ok(())
    });
}

/// The sidebar lies over everything, so the keyboard goes there with it, and back.
async fn sidebar_on_top(stage: Stage) -> Result<(), Failure> {
    let is_gone = || stage.named("sidebar").is_none();
    for back in ["f6", "shift+f9", "escape"] {
        goes_to(&stage, "shift+f9", "sidebar").await?;
        goes_to(&stage, back, "table").await?;
        stage.until("the sidebar is gone", is_gone).await?;
    }
    goes_to(&stage, "f9", "detail").await?;
    for back in ["f6", "shift+f9", "escape"] {
        goes_to(&stage, "shift+f9", "sidebar").await?;
        goes_to(&stage, back, "detail").await?;
        stage.until("the sidebar is gone", is_gone).await?;
    }
    goes_to(&stage, "f9", "table").await
}

#[test]
fn keys_leave_a_sidebar_on_top_at_700() {
    at("panes::keys_leave_a_sidebar_on_top_at_700", (700, 800), sidebar_on_top);
}

#[test]
fn keys_leave_a_sidebar_on_top_at_360() {
    at("panes::keys_leave_a_sidebar_on_top_at_360", (360, 640), sidebar_on_top);
}
