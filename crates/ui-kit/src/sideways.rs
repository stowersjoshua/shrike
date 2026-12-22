//! Sideways scroll bars that cover nothing.

use gtk::prelude::*;

/// Height of the sideways scroll bar under the pointer, after [`slim_sideways_bar`]. GTK lays it
/// over the content, where it would take the clicks for what is below. So keep this much free of
/// content at the bottom of what scrolls.
pub const SIDEWAYS_BAR: i32 = 14;

/// Makes the sideways scroll bar take no clicks beyond [`SIDEWAYS_BAR`]. The rules are in
/// `style.css`.
pub fn slim_sideways_bar(scroller: &gtk::ScrolledWindow) {
    scroller.add_css_class("slim-sideways-bar");
}
