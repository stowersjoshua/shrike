//! Tells a screen reader what happened.

use gtk::prelude::*;

/// Has a screen reader say this, for what somebody who sees the screen notices by itself. Does
/// nothing on a desktop without support for screen readers.
///
/// Never call GTK's own `announce`. Without a bus for assistive technology, GTK 4.24 stands in a
/// class made for tests that has no code for announcements, and calls it all the same. That ends
/// the process as soon as the widget had the focus once.
#[expect(clippy::disallowed_methods, reason = "this is what others are to use")]
pub fn announce(widget: &impl IsA<gtk::Widget>, text: &str) {
    // The window speaks, because GTK drops what comes from a widget that never had the focus.
    let Some(window) = widget.root() else { return };
    if text.is_empty() || window.in_destruction() || is_turned_off() {
        return;
    }
    tracing::trace!(from = widget.type_().name(), "said to screen readers");
    if window.at_context().type_().name() != "GtkTestATContext" {
        window.announce(text, gtk::AccessibleAnnouncementPriority::Medium);
    }
}

/// Then widgets have no context at all, and asking for it is an error.
fn is_turned_off() -> bool {
    std::env::var("GTK_A11Y").is_ok_and(|value| value.eq_ignore_ascii_case("none"))
}
