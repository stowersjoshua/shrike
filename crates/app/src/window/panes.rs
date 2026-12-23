//! Sidebar, content and detail pane: which one has the keyboard, also when one lies over the others.

use adw::prelude::*;
use gtk::glib;

use super::Shell;

impl Shell {
    /// The view, or the task if that lies over it: what is below takes no focus.
    pub(super) fn focus_view(&self) {
        if self.inner.is_collapsed() && self.inner.shows_sidebar() {
            if !self.has_focus_in(self.inner.sidebar()) {
                self.detail.focus();
            }
            return;
        }
        match self.shown_view() {
            Some(view) => view.focus(),
            // From inside, this would go one row further.
            None if self.pages.focus_child().is_none() => {
                self.pages.child_focus(gtk::DirectionType::TabForward);
            }
            None => {}
        }
    }

    /// A file lies over everything. What is below cannot be reached by keys or a screen reader.
    pub(super) fn cover(&self, is_covered: bool) {
        self.outer.set_child_visible(!is_covered);
        self.registry.cover(is_covered);
    }

    pub(super) fn has_focus_in(&self, pane: Option<gtk::Widget>) -> bool {
        let focus = GtkWindowExt::focus(&self.window);
        pane.zip(focus).is_some_and(|(pane, focus)| focus == pane || focus.is_ancestor(&pane))
    }

    /// Sidebar, content, detail pane, and around again.
    pub(super) fn focus_next_pane(&self) {
        if self.has_focus_in(self.outer.sidebar()) {
            if self.outer.is_collapsed() {
                // It lies over the others.
                self.hide_sidebar();
            } else {
                self.focus_view();
            }
        } else if self.has_focus_in(self.inner.sidebar()) || !self.inner.shows_sidebar() {
            if self.outer.shows_sidebar() {
                self.sidebar.focus();
            } else {
                self.focus_view();
            }
        } else {
            self.detail.focus();
        }
    }

    /// Hides the sidebar, and does not leave the keyboard behind in it: GTK would give the focus to
    /// the first button that it finds.
    fn hide_sidebar(&self) {
        let is_inside = self.has_focus_in(self.outer.sidebar());
        self.outer.set_show_sidebar(false);
        if is_inside {
            self.focus_view();
        }
    }

    pub(super) fn toggle_sidebar(&self) {
        if self.outer.shows_sidebar() {
            self.hide_sidebar();
        } else {
            self.outer.set_show_sidebar(true);
        }
    }

    /// The keyboard goes along with a sidebar that lies over everything, also if Escape or a click
    /// beside it closes it.
    pub(super) fn sidebar_toggled(&self) {
        if !self.outer.is_collapsed() {
            return;
        }
        if self.outer.shows_sidebar() {
            self.sidebar.focus();
        } else if self.has_focus_in(self.outer.sidebar()) {
            self.focus_view();
        }
    }

    /// Escape closes a pane that lies over others. With two of them, libadwaita would begin with the
    /// one below, so the sidebar, which is on top, takes the key first.
    pub(super) fn close_sidebar_first(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let on_top = weak.upgrade().filter(|shell| {
                let focus = GtkWindowExt::focus(&shell.window);
                // A menu closes itself.
                let in_menu =
                    focus.is_some_and(|f| f.ancestor(gtk::Popover::static_type()).is_some());
                shell.outer.is_collapsed() && shell.outer.shows_sidebar() && !in_menu
            });
            match on_top {
                Some(shell) if key == gtk::gdk::Key::Escape => {
                    shell.hide_sidebar();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.outer.add_controller(keys);
    }
}
