//! The real window with the invented data, in a headless compositor. These tests look at the
//! widgets and at what they draw, so nobody has to compare pictures.

#![cfg(test)]
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

mod agents;
mod detail_width;
mod files;
mod folders;
mod menus;
mod panes;
mod patches;
mod scroll_bars;
mod stage;
mod styles;
mod themes;
mod updates;
mod widths;
