//! Nothing is cut off at any width, and the keyboard gets into every pane.
//!
//! A text that ends in an ellipsis is not cut off as long as enough of it is left to read, and
//! neither is what scrolling can bring into view.

use adw::prelude::*;
use demo::known::{folders, tasks};
use gtk::graphene::Rect;
use model::Scope;
use ui_kit::{ViewKind, describe};

use crate::menus;
use crate::stage::{Failure, Look, Stage, bounds, children, name_of, play, visit};

/// Widths of libadwaita's shadows and of outlines that are drawn over the edge.
const EDGE: f32 = 1.0;
/// The least number of letters that still tell something.
const LETTERS: i32 = 3;

/// Everything on screen that a person could not see completely.
fn cut_off(stage: &Stage) -> Vec<String> {
    let mut found = Vec::new();
    let window = stage.root();
    let (width, height) = stage.size;
    if (window.width(), window.height()) != (width, height) {
        found.push(format!("the window needs {}x{}", window.width(), window.height()));
    }
    let everywhere = Rect::new(0.0, 0.0, width as f32, height as f32);
    look(&window, everywhere, &mut found);
    for popover in popovers(stage) {
        // What is in it is measured from its own corner.
        if let Some(content) = popover.first_child()
            && let Some(room) = bounds(&content)
        {
            look(&content, room, &mut found);
        }
        if let Some(place) = menus::place(&popover)
            && !everywhere.inset_r(-EDGE, -EDGE).contains_rect(&place)
        {
            found.push(format!("a popover at {} leaves the window", text(&place)));
        }
    }
    found
}

/// `room` is where things can be seen, at once or after scrolling.
fn look(widget: &gtk::Widget, room: Rect, found: &mut Vec<String>) {
    if !widget.is_mapped() || widget.width() == 0 || widget.height() == 0 {
        return;
    }
    if widget.is::<gtk::Popover>() {
        return; // Not inside of what it belongs to.
    }
    // Shades, shadows and the handles of scroll bars: the toolkit draws them where it wants.
    if widget.type_().name().ends_with("Gizmo") {
        return;
    }
    let Some(at) = bounds(widget) else { return };
    if !room.inset_r(-EDGE, -EDGE).contains_rect(&at) {
        found.push(format!("{} at {} leaves {}", name_of(widget), text(&at), text(&room)));
        return;
    }
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        let layout = label.layout();
        let (wide, tall) = layout.pixel_size();
        if wide > widget.width() + 1 || tall > widget.height() + 1 {
            found.push(format!("{} needs {wide}x{tall}, but is {}", name_of(widget), text(&at)));
        }
        let letter = label.pango_context().metrics(None, None).approximate_char_width();
        let least = LETTERS * letter / gtk::pango::SCALE;
        if layout.is_ellipsized() && widget.width() < least {
            found.push(format!("nothing is left of {} at {}", name_of(widget), text(&at)));
        }
    }
    // The content of a scrolled window moves inside a `GtkViewport`, or by itself.
    let mut inside = room;
    if let Some(scrolls) = widget.dynamic_cast_ref::<gtk::Scrollable>() {
        let reach = |adjustment: Option<gtk::Adjustment>, start: f32, size: f32| match adjustment {
            Some(a) => {
                let from = start - (a.value() - a.lower()) as f32;
                // The page is what is left of the size inside of the padding.
                let padding = size - a.page_size() as f32;
                (from, size.max((a.upper() - a.lower()) as f32 + padding))
            }
            None => (start, size),
        };
        let (x, width) = reach(scrolls.hadjustment(), at.x(), at.width());
        let (y, height) = reach(scrolls.vadjustment(), at.y(), at.height());
        inside = Rect::new(x, y, width, height);
    }
    for part in describe::parts(widget) {
        let place = part.bounds.offset_r(at.x(), at.y());
        if !inside.inset_r(-EDGE, -EDGE).contains_rect(&place) {
            let (kind, label) = (part.kind, part.label);
            found.push(format!("{kind} {label:?} at {} leaves {}", text(&place), text(&inside)));
        }
    }
    for child in children(widget) {
        look(&child, inside, found);
    }
}

fn text(r: &Rect) -> String {
    format!("{},{} {}x{}", r.x(), r.y(), r.width(), r.height())
}

pub fn all_fits(stage: &Stage, state: &str) -> Result<(), Failure> {
    let found = cut_off(stage);
    if found.is_empty() {
        return Ok(());
    }
    Err(format!("{state}, at {:?}:\n{}", stage.size, found.join("\n")).into())
}

/// The focus is in this pane, and nothing lies over the place where it is.
pub fn is_in(stage: &Stage, pane: &str) -> bool {
    let (Some(focus), Some(pane_widget)) = (stage.focus(), stage.named(pane)) else {
        return false;
    };
    if !stage.has_focus_in(pane) {
        return false;
    }
    let Some(at) = bounds(&focus).map(|bounds| bounds.center()) else { return false };
    let top = stage.root().pick(at.x().into(), at.y().into(), gtk::PickFlags::INSENSITIVE);
    top.is_some_and(|top| top == pane_widget || top.is_ancestor(&pane_widget))
}

/// Presses F6, the key for the next pane, until the focus is in this one.
async fn walk_to(stage: &Stage, pane: &str) -> Result<(), Failure> {
    for _ in 0..3 {
        if is_in(stage, pane) {
            return Ok(());
        }
        stage.key("f6").await?;
    }
    stage.until(&format!("F6 gets to {pane} at {:?}", stage.size), || is_in(stage, pane)).await
}

/// Only what the user can do: every view and every pane is opened by its key.
async fn visit_all(stage: &Stage) -> Result<(), Failure> {
    let folder = folders::ESTUARY_MAPPER;
    stage.go(ViewKind::Table, folder).await?;
    let views = [ViewKind::MyWork].into_iter().chain(ViewKind::FOLDER);
    for (number, kind) in (1..).zip(views) {
        stage.key(&format!("ctrl+{number}")).await?;
        let mine = kind == ViewKind::MyWork;
        let scope = if mine { Scope::MyWork } else { Scope::Folder(folder) };
        stage.has_tasks(kind, scope).await?;
        let (view, at) = (kind.id(), stage.size);
        stage.until(&format!("{view} has the focus at {at:?}"), || is_in(stage, view)).await?;
        all_fits(stage, view)?;

        // The longest words are in the folder; My Work shows whatever is there.
        let task = match mine {
            true => stage.window.context().data.tasks().tasks.first().ok_or("no tasks")?.id,
            false => tasks::UNBREAKABLE_TITLE,
        };
        stage.window.context().selection.select_only(task);
        stage.key("f9").await?;
        stage.until("the task is open", || stage.named("detail-status").is_some()).await?;
        walk_to(stage, "detail").await?;
        all_fits(stage, &format!("{view} with a task"))?;
        stage.key("f9").await?;
        stage.until("the task is closed", || stage.named("detail").is_none()).await?;
        stage.until(&format!("{view} has the focus again"), || is_in(stage, view)).await?;

        let hidden = stage.named("sidebar").is_none();
        if hidden {
            stage.key("shift+f9").await?;
            stage.until("the sidebar is there", || stage.named("sidebar").is_some()).await?;
        }
        walk_to(stage, "sidebar").await?;
        all_fits(stage, &format!("{view} with the sidebar"))?;
        if hidden {
            stage.key("shift+f9").await?;
            stage.until("the sidebar is gone", || stage.named("sidebar").is_none()).await?;
        }
        walk_to(stage, view).await?;
    }
    Ok(())
}

/// Every popover that is open.
fn popovers(stage: &Stage) -> Vec<gtk::Popover> {
    let mut open = Vec::new();
    visit(&stage.root(), &mut |widget| open.extend(widget.downcast_ref::<gtk::Popover>().cloned()));
    open
}

/// Does what a click on this button does.
fn press(stage: &Stage, name: &str) -> Result<(), Failure> {
    let button = stage.named(name).and_downcast::<gtk::Button>();
    button.ok_or(format!("no button {name}"))?.emit_clicked();
    Ok(())
}

fn act(stage: &Stage, action: &str) -> Result<(), Failure> {
    let known = stage.root().activate_action(action, None);
    known.map_err(|error| format!("{action}: {error}").into())
}

async fn popover_fits(stage: &Stage, name: &str) -> Result<(), Failure> {
    stage.until(&format!("{name} is open"), || !popovers(stage).is_empty()).await?;
    stage.settle().await;
    // One that found no place closes at once.
    if popovers(stage).is_empty() {
        return Err(format!("{name} closed by itself at {:?}", stage.size).into());
    }
    all_fits(stage, name)
}

async fn close_popovers(stage: &Stage) -> Result<(), Failure> {
    for popover in popovers(stage) {
        popover.popdown();
    }
    stage.until("the popover is closed", || popovers(stage).is_empty()).await?;
    stage.settle().await;
    Ok(())
}

/// Every dialog, and the forms and menus that open in and above the views.
async fn open_all(stage: &Stage) -> Result<(), Failure> {
    stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
    let window = stage.window.window();
    let dialog = || window.visible_dialog();
    for (name, action) in [
        ("the new task", "win.new-task"),
        ("the preferences", "win.preferences"),
        ("the shortcuts", "win.shortcuts"),
        ("the facts about the application", "win.about"),
    ] {
        act(stage, action)?;
        stage.until(&format!("{name} is open"), || dialog().is_some()).await?;
        stage.settle().await;
        all_fits(stage, name)?;
        let open = dialog().ok_or("it closed")?;
        if let Some(preferences) = open.downcast_ref::<adw::PreferencesDialog>() {
            for page in ["notifications", "spaces", "files", "agents"] {
                preferences.set_visible_page_name(page);
                stage.settle().await;
                all_fits(stage, &format!("{name}, {page}"))?;
            }
        }
        if name == "the new task" {
            for button in
                ["new-task-folder", "new-task-parent", "new-task-assignees", "new-task-status"]
            {
                press(stage, button)?;
                popover_fits(stage, button).await?;
                close_popovers(stage).await?;
            }
        }
        open.force_close();
        stage.until(&format!("{name} is closed"), || dialog().is_none()).await?;
    }
    stage.key("ctrl+k").await?;
    stage.until("the palette is open", || stage.named("palette").is_some()).await?;
    all_fits(stage, "the palette")?;
    stage.key("Escape").await?;

    act(stage, "win.saved-views")?;
    popover_fits(stage, "the saved views").await?;
    close_popovers(stage).await?;
    stage.key("f10").await?;
    popover_fits(stage, "the main menu").await?;
    close_popovers(stage).await?;

    stage.window.show_task(tasks::SHORELINE_DRIFT);
    stage.until("the task is open", || stage.named("detail-dates").is_some()).await?;
    stage.settle().await;
    for button in [
        "detail-status",
        "detail-assignees",
        "detail-dates",
        "detail-importance",
        "detail-add-folder",
        "detail-more-fields",
        "detail-add-link",
    ] {
        press(stage, button)?;
        popover_fits(stage, button).await?;
        close_popovers(stage).await?;
    }
    stage.key("f9").await?;

    stage.go(ViewKind::Gantt, folders::HARBOR_DRONE).await?;
    stage.window.context().selection.select_only(tasks::SHORELINE_DRIFT);
    for action in ["view.move-chain", "view.edit-links"] {
        act(stage, action)?;
        popover_fits(stage, action).await?;
        if action == "view.edit-links" {
            stage.key("Return").await?;
            stage.until("the link is open", || stage.named("finish-to-start").is_some()).await?;
            popover_fits(stage, "the link").await?;
        }
        close_popovers(stage).await?;
    }
    Ok(())
}

fn at(name: &str, size: (i32, i32)) {
    with_text(name, size, 1.0);
}

fn with_text(name: &str, size: (i32, i32), text_scale: f64) {
    play(name, &[Look { size, text_scale, ..Look::default() }], async |_, desktop| {
        visit_all(&desktop.open(None).await?).await
    });
}

#[test]
fn cap_adaptive__widths_360() {
    at("widths::cap_adaptive__widths_360", (360, 640));
}

#[test]
fn cap_adaptive__widths_640() {
    at("widths::cap_adaptive__widths_640", (640, 800));
}

#[test]
fn cap_adaptive__widths_960() {
    at("widths::cap_adaptive__widths_960", (960, 1000));
}

#[test]
fn cap_adaptive__widths_1280() {
    at("widths::cap_adaptive__widths_1280", (1280, 800));
}

#[test]
fn cap_adaptive__widths_2560() {
    at("widths::cap_adaptive__widths_2560", (2560, 1440));
}

#[test]
fn cap_adaptive__widths_360_large_text() {
    with_text("widths::cap_adaptive__widths_360_large_text", (360, 640), 1.5);
}

#[test]
fn cap_adaptive__widths_700_large_text() {
    with_text("widths::cap_adaptive__widths_700_large_text", (700, 800), 1.5);
}

#[test]
fn cap_adaptive__widths_1280_large_text() {
    with_text("widths::cap_adaptive__widths_1280_large_text", (1280, 800), 1.5);
}

fn dialogs(name: &str, size: (i32, i32), text_scale: f64) {
    play(name, &[Look { size, text_scale, ..Look::default() }], async |_, desktop| {
        open_all(&desktop.open(None).await?).await
    });
}

#[test]
fn cap_adaptive__widths_dialogs_360() {
    dialogs("widths::cap_adaptive__widths_dialogs_360", (360, 640), 1.0);
}

#[test]
fn cap_adaptive__widths_dialogs_360_large_text() {
    dialogs("widths::cap_adaptive__widths_dialogs_360_large_text", (360, 640), 1.5);
}

#[test]
fn cap_adaptive__widths_dialogs_1280() {
    dialogs("widths::cap_adaptive__widths_dialogs_1280", (1280, 800), 1.0);
}

#[test]
fn cap_adaptive__widths_dialogs_1280_large_text() {
    dialogs("widths::cap_adaptive__widths_dialogs_1280_large_text", (1280, 800), 1.5);
}
