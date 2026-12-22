//! Which crate shows what. Connecting a finished view is one line here.

use std::rc::Rc;

use ui_kit::{DetailView, View, ViewContext, ViewKind};

use crate::placeholder;

/// Builds a view when it is first opened.
pub fn build(kind: ViewKind, context: ViewContext) -> Rc<dyn View> {
    match kind {
        ViewKind::MyWork => placeholder::view(kind, context),
        ViewKind::Table => placeholder::view(kind, context),
        ViewKind::Board => placeholder::view(kind, context),
        ViewKind::Gantt => placeholder::view(kind, context),
        ViewKind::Calendar => placeholder::view(kind, context),
    }
}

pub fn detail(context: ViewContext) -> Rc<dyn DetailView> {
    ui_detail::new(context)
}

/// Asks for a new task.
pub use ui_detail::new_task;
