//! The task pane and the dialog for new tasks.
//!
//! [`new`] makes the pane, [`new_task`] opens the dialog, and [`problem_card`] asks what to do about
//! an edit that Wrike did not take. Each section of the pane is a module
//! with an `update` that takes the whole [`model::TaskDetail`] and touches only what differs, so
//! that a refresh never disturbs what the user is doing. Everything half-written goes through
//! `drafts`, and every edit through [`ui_kit::Edits`].

use std::rc::Rc;

use ui_kit::{DetailView, ViewContext};

mod approvals;
mod attachments;
mod comments;
mod composer;
mod custom;
mod cx;
mod dates;
mod description;
mod drafts;
mod editor;
mod links;
mod new_task;
mod pane;
mod parts;
mod pictures;
mod problems;
mod properties;
mod render;
mod rich_view;
mod subtasks;
mod task_picker;
mod title;
mod toolbar;
mod value;

pub use new_task::new_task;
pub use problems::problem_card;

/// Builds the pane that shows one task.
pub fn new(context: ViewContext) -> Rc<dyn DetailView> {
    style();
    pane::new(context)
}

/// Loads the rules of this crate, once.
fn style() {
    thread_local! {
        static LOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !LOADED.replace(true) {
        ui_kit::add_style(include_str!("style.css"));
    }
}
