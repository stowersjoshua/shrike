//! Menus and pickers can be seen whole, wherever they open.

use demo::known::folders;
use gtk::gdk::Rectangle;
use gtk::graphene::Rect;
use gtk::prelude::*;
use ui_kit::change::shift_picker;
use ui_kit::{Pick, ViewKind, date_picker, folder_picker, person_picker, pop_at, task_menu};

use crate::stage::{Desktop, Failure, Look, Stage, bounds, children, pause, play};

/// The part of a popover inside its shadow, as a place in the window.
pub fn place(popover: &gtk::Popover) -> Option<Rect> {
    let content = children(popover.upcast_ref()).next()?;
    let inside = bounds(&content)?;
    let surface = popover.surface()?.downcast::<gtk::gdk::Popup>().ok()?;
    let (x, y) = NativeExt::surface_transform(popover);
    let (x, y) = (x as f32 + surface.position_x() as f32, y as f32 + surface.position_y() as f32);
    Some(inside.offset_r(x, y))
}

/// The height that the content of a popover asks for.
fn wanted(popover: &gtk::Popover) -> f32 {
    let content = children(popover.upcast_ref()).next();
    content.map_or(0, |content| content.measure(gtk::Orientation::Vertical, -1).1) as f32
}

async fn all_seen(stage: &Stage) -> Result<(), Failure> {
    let context = stage.window.context();
    let view = stage.named(ViewKind::Table.id()).ok_or("no table")?;
    let start = bounds(&view).ok_or("the table has no place")?;
    let catalog = context.data.catalog();
    let task = context.data.tasks().tasks.first().ok_or("no tasks")?.clone();
    let (width, height) = (stage.size.0 as f32, stage.size.1 as f32);
    let mut bad = Vec::new();
    for (part, tall) in
        [(0.0, 1), (0.25, 28), (0.5, 1), (0.5, 28), (0.75, 28), (0.9, 28), (0.99, 1)]
    {
        let y = (part * start.height()) as i32;
        for x in [0, view.width() / 3, view.width() - 1] {
            let at = Rectangle::new(x, y, 1, tall);
            let popovers = [
                ("the menu", task_menu(&[])),
                ("the people", person_picker(&catalog, Vec::new(), Pick::Many, |_| {})),
                ("the folders", folder_picker(&catalog, Vec::new(), Pick::Many, |_| {})),
                ("the dates", date_picker(context.data.clock(), None, true, |_| {})),
                ("the days to move by", shift_picker(vec![task.clone()], context)),
            ];
            for (name, popover) in popovers {
                pop_at(&popover, &view, Some(at));
                stage.until("it is open", || popover.is_mapped()).await?;
                stage.settle().await;
                let (seen, wanted) = (
                    place(&popover).ok_or(format!("{name} at {x},{y} {tall} is gone"))?,
                    wanted(&popover),
                );
                let inside = Rect::new(0.0, 0.0, width, height).contains_rect(&seen);
                // One that is higher than the window scrolls. A line of a pixel is above it.
                if !inside || seen.height() < wanted.min(height - 1.0) {
                    let (from, to) = (seen.y(), seen.y() + seen.height());
                    let (left, right) = (seen.x(), seen.x() + seen.width());
                    bad.push(format!(
                        "{name} at {x},{y}: {left},{from} to {right},{to}, and wants {wanted}"
                    ));
                }
                popover.popdown();
                stage.until("it is closed", || popover.parent().is_none()).await?;
                pause(1).await;
            }
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!("cut off in a window of {width}x{height}:\n{}", bad.join("\n")).into())
}

fn at(name: &str, size: (i32, i32)) {
    with_text(name, size, 1.0);
}

fn with_text(name: &str, size: (i32, i32), text_scale: f64) {
    play(name, &[Look { size, text_scale, ..Look::default() }], async |_, desktop: Desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        all_seen(&stage).await
    });
}

#[test]
fn cap_adaptive__widths_menus_are_whole_in_a_large_window() {
    at("menus::cap_adaptive__widths_menus_are_whole_in_a_large_window", (1280, 800));
}

#[test]
fn cap_adaptive__widths_menus_are_whole_in_half_a_screen() {
    at("menus::cap_adaptive__widths_menus_are_whole_in_half_a_screen", (1280, 540));
}

#[test]
fn cap_adaptive__widths_menus_are_whole_in_a_narrow_window() {
    at("menus::cap_adaptive__widths_menus_are_whole_in_a_narrow_window", (360, 640));
}

#[test]
fn cap_adaptive__widths_menus_scroll_in_a_low_window() {
    at("menus::cap_adaptive__widths_menus_scroll_in_a_low_window", (700, 400));
}

#[test]
fn cap_adaptive__widths_menus_are_whole_with_large_text() {
    with_text("menus::cap_adaptive__widths_menus_are_whole_with_large_text", (360, 640), 1.5);
}
