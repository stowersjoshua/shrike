//! The entry that opens on top of a cell.

use gtk::prelude::*;
use ui_kit::{Preedit, SpellChecker, Spelling, describe};

/// What a key in the entry asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// Enter: store it.
    Done,
    /// Tab and Shift+Tab: store it and go to the next cell, or the one before.
    Next(i32),
    /// Escape: forget it.
    Cancel,
    /// The focus went elsewhere.
    Away,
}

#[derive(Clone, Debug)]
pub struct Editor {
    root: gtk::Box,
    text: gtk::Text,
    problem: gtk::Label,
}

impl Editor {
    pub fn new(label: &str, text: &str, indent: i32, on_leave: impl Fn(Leave) + 'static) -> Self {
        let entry = gtk::Text::builder().hexpand(true).text(text).build();
        describe::set_label(&entry, label);
        entry.set_widget_name("cell-editor");
        let problem = gtk::Label::builder()
            .visible(false)
            .css_classes(["error", "caption"])
            .accessible_role(gtk::AccessibleRole::Alert)
            .build();
        let root = gtk::Box::builder().spacing(8).css_classes(["cell-editor"]).build();
        root.append(&entry);
        root.append(&problem);
        entry.set_margin_start(indent);
        let this = Self { root, text: entry, problem };

        let leave = std::rc::Rc::new(on_leave);
        this.text.connect_activate({
            let leave = leave.clone();
            move |_| leave(Leave::Done)
        });
        this.text.connect_changed({
            let problem = this.problem.clone();
            move |_| problem.set_visible(false)
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let (leave, preedit) = (leave.clone(), Preedit::of(&this.text));
            move |_, key, _, _| {
                if preedit.is_active() {
                    return gtk::glib::Propagation::Proceed;
                }
                let ask = match key {
                    gtk::gdk::Key::Escape => Leave::Cancel,
                    gtk::gdk::Key::Tab => Leave::Next(1),
                    gtk::gdk::Key::ISO_Left_Tab => Leave::Next(-1),
                    _ => return gtk::glib::Propagation::Proceed,
                };
                leave(ask);
                gtk::glib::Propagation::Stop
            }
        });
        this.text.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave({
            let text = this.text.downgrade();
            move |_| {
                let (text, leave) = (text.clone(), leave.clone());
                // The window lost the focus if this entry still has it inside the window.
                gtk::glib::idle_add_local_once(move || {
                    let Some(text) = text.upgrade() else { return };
                    let inside = text.root().and_then(|root| root.focus());
                    if inside.is_none_or(|focus| focus != text) {
                        leave(Leave::Away);
                    }
                });
            }
        });
        this.text.add_controller(focus);
        this
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn text(&self) -> String {
        self.text.text().into()
    }

    pub fn set_text(&self, text: &str) {
        self.text.set_text(text);
    }

    /// For titles. Other values are no prose.
    pub fn check_spelling(&self, spelling: &Spelling) {
        SpellChecker::watch_entry(&self.text, spelling);
    }

    pub fn on_change(&self, f: impl Fn(&str) + 'static) {
        self.text.connect_changed(move |text| f(&text.text()));
    }

    pub fn focus(&self, select: bool) {
        if select {
            self.text.grab_focus();
        } else {
            self.text.grab_focus_without_selecting();
            self.text.set_position(-1);
        }
    }

    pub fn set_busy(&self, busy: bool) {
        self.text.set_editable(!busy);
    }

    /// Says what is wrong next to the text, which stays.
    pub fn complain(&self, problem: &str) {
        // The entry grows over its neighbors rather than hiding what was typed.
        self.text.set_width_request(self.text.width().clamp(60, 240));
        self.problem.set_text(problem);
        self.problem.set_visible(true);
    }
}
