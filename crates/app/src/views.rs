//! Which crate shows what. Connecting a finished view is one line here.

use std::rc::Rc;

use ui_kit::{DetailView, View, ViewContext, ViewKind};

/// Every view is built now. This keeps the stand-in compiling until its file is deleted.
#[expect(dead_code, reason = "crates/app/src/placeholder.rs can go in a change that owns it")]
const STAND_IN: fn(ViewKind, ViewContext) -> Rc<dyn View> = crate::placeholder::view;

/// Builds a view when it is first opened.
pub fn build(kind: ViewKind, context: ViewContext) -> Rc<dyn View> {
    match kind {
        ViewKind::MyWork | ViewKind::Table => ui_table::new(kind, context),
        ViewKind::Board => ui_board::new(context),
        ViewKind::Gantt => ui_gantt::new(context),
        ViewKind::Calendar => ui_calendar::new(context),
    }
}

pub fn detail(context: ViewContext) -> Rc<dyn DetailView> {
    ui_detail::new(context)
}

/// Asks for a new task.
pub use ui_detail::new_task;
