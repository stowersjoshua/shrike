//! Shows the files of a task over the whole window, one after the other.
//!
//! Pictures and texts are shown here; for everything else there is a page with a button that opens
//! the desktop's program, so going through the files never starts one by itself. [`Viewer`] is a
//! layer that the application puts over its content. It knows neither the task pane nor the
//! window, so that other places can show files with it as well.
//!
//! `read` turns files into something to show, away from the main thread, `canvas` draws pictures,
//! and `pages` has what is shown instead of a file.

mod canvas;
mod pages;
mod read;
mod viewer;

pub use viewer::Viewer;

/// Loads the rules of this crate, once.
fn style() {
    thread_local! {
        static LOADED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !LOADED.replace(true) {
        ui_kit::add_style(include_str!("style.css"));
    }
}
