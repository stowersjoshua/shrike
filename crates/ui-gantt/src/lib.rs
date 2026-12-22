//! Gantt view: a task list beside a timeline.
//!
//! `timeline` lays out bars and links, finds what is under the pointer and turns drags into edits.
//! This crate draws the result and forwards input:
//!
//! * [`chart`]: the state behind the picture, without widgets
//! * [`canvas`]: the widget, made of layers that are redrawn one by one
//! * [`draw`]: what each layer looks like
//! * [`view`]: the `ui_kit::View`
//! * [`follow`], [`camera`], [`choice`]: its data, what is on screen, and what the user chose
//! * [`pointer`], [`keys`], [`popovers`]: input
//! * [`edit`]: from a preview to an edit
//! * [`spoken`]: the rows for screen readers

mod camera;
mod canvas;
mod chart;
mod choice;
mod draw;
mod edit;
mod follow;
mod keys;
mod parts;
mod pointer;
mod popovers;
mod spoken;
#[cfg(test)]
mod tests;
mod view;

use std::rc::Rc;

use ui_kit::{View, ViewContext};

/// The Gantt view for the application.
pub fn new(context: ViewContext) -> Rc<dyn View> {
    view::Gantt::new(context)
}
