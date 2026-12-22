//! Table view and My Work.

mod actions;
mod bar;
mod change;
mod columns;
mod content;
mod cursor;
mod drafts;
mod editing;
mod editor;
mod grid;
mod header;
mod lines;
mod members;
mod pick;
mod row;
mod view;

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests;

use std::rc::Rc;

use ui_kit::{View, ViewContext, ViewKind};

// The keys of the application change the location and the assignees by the same rules.
pub use members::Members;
pub use pick::folders as folder_picker;

/// The table of a folder, or My Work.
pub fn new(kind: ViewKind, context: ViewContext) -> Rc<dyn View> {
    ui_kit::add_style(include_str!("style.css"));
    view::TableView::build(kind, context)
}
