//! Month and week calendar view.
//!
//! [`new`] makes the view. Inside, `plan` decides what is shown, `layout` where it goes, `moves`
//! what a drag does to dates and `cursor` where the arrow keys lead. None of these uses GTK.
//! `canvas` is the grid: `scroll` moves it, `show` and `draw` paint it, `input` and `drag` turn
//! events into changes. `side` is the list of tasks without dates, and `view` connects all of it
//! to the application, with its `commands` and the `menu` on tasks.

mod canvas;
mod commands;
mod cursor;
mod drag;
mod draw;
mod input;
mod layout;
mod menu;
mod month_picker;
mod moves;
mod plan;
mod scroll;
mod show;
mod side;
mod view;

pub use view::new;
