//! The menu of a marked word: corrections, then the usual menu of a text field.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::graphene::Point;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use super::checker::Inner;
use crate::{describe, pop_at};

/// As GTK's own, whose entries come below everything that can be added to it.
const USUAL: [&[(&str, &str)]; 3] = [
    &[
        ("Cu_t", "clipboard.cut"),
        ("_Copy", "clipboard.copy"),
        ("_Paste", "clipboard.paste"),
        ("_Delete", "selection.delete"),
    ],
    &[("_Undo", "text.undo"), ("_Redo", "text.redo")],
    &[("Select _All", "selection.select-all"), ("Insert _Emoji", "misc.insert-emoji")],
];

/// Opens it with the right mouse button and with the keys for menus. Elsewhere in the text the
/// field has its own.
pub(super) fn connect(this: &Rc<Inner>, widget: &gtk::Widget) {
    let actions = gio::SimpleActionGroup::new();
    let correct = gio::SimpleAction::new("correct", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(this);
    correct.connect_activate(move |_, text| {
        if let (Some(this), Some(text)) = (weak.upgrade(), text.and_then(|text| text.str())) {
            this.correct(text);
        }
    });
    actions.add_action(&correct);
    let learn = gio::SimpleAction::new("learn", None);
    let weak = Rc::downgrade(this);
    learn.connect_activate(move |_, _| {
        if let Some(this) = weak.upgrade() {
            this.spelling.learn(this.word.borrow().clone());
        }
    });
    actions.add_action(&learn);
    widget.insert_action_group("spelling", Some(&actions));

    let click = gtk::GestureClick::builder()
        .button(gdk::BUTTON_SECONDARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    let weak = Rc::downgrade(this);
    click.connect_pressed(move |click, _, x, y| {
        let Some(this) = weak.upgrade() else { return };
        let word = this.field.find(&this.shown.borrow(), &Point::new(x as f32, y as f32));
        if let Some(word) = word {
            click.set_state(gtk::EventSequenceState::Claimed);
            this.open(word);
        }
    });
    widget.add_controller(click);

    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(this);
    keys.connect_key_pressed(move |_, key, _, modifiers| {
        let is_menu = key == gdk::Key::Menu
            || (key == gdk::Key::F10 && modifiers.contains(gdk::ModifierType::SHIFT_MASK));
        let Some(this) = weak.upgrade().filter(|this| is_menu && !this.preedit.is_active()) else {
            return glib::Propagation::Proceed;
        };
        // Also for the word that is being typed, although it is not marked yet.
        let word = this.marks.borrow().at(this.field.cursor());
        match word {
            Some(word) => {
                this.open(word);
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        }
    });
    widget.add_controller(keys);
}

/// Keeps what is on screen in place. A pane scrolls to the start of a field that gets the focus,
/// and in a long text that is far away from the word.
struct Holding(Option<gtk::Viewport>);

impl Holding {
    fn of(widget: &gtk::Widget) -> Self {
        let pane = widget.ancestor(gtk::Viewport::static_type()).and_downcast::<gtk::Viewport>();
        let pane = pane.filter(gtk::Viewport::is_scroll_to_focus);
        if let Some(pane) = &pane {
            pane.set_scroll_to_focus(false);
        }
        Self(pane)
    }

    fn end(self) {
        if let Some(pane) = self.0 {
            pane.set_scroll_to_focus(true);
        }
    }
}

impl Inner {
    fn open(self: &Rc<Self>, place: std::ops::Range<i32>) {
        let word = self.field.read(&place);
        self.marks.borrow_mut().hold(place);
        self.word.replace(word.clone());
        if let Some(widget) = self.field.widget() {
            let holding = Holding::of(&widget);
            self.field.focus();
            holding.end();
        }
        let corrections = self.spelling.backend().corrections(word.clone());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let corrections = corrections.await.unwrap_or_else(|error| {
                tracing::debug!(%error, "no corrections");
                Vec::new()
            });
            // It takes a moment, in which the text can change or the field can go.
            if let Some(this) = weak.upgrade()
                && let Some(place) = this.held()
                && *this.word.borrow() == word
                && let Some(widget) = this.field.widget().filter(gtk::Widget::is_mapped)
            {
                this.pop(&widget, &word, &corrections, &this.field.areas(&place));
            }
        });
    }

    fn pop(
        self: &Rc<Self>,
        widget: &gtk::Widget,
        word: &str,
        corrections: &[String],
        areas: &[gtk::graphene::Rect],
    ) {
        let menu = gio::Menu::new();
        let first = gio::Menu::new();
        for correction in corrections {
            let entry = gio::MenuItem::new(Some(correction), None);
            entry.set_action_and_target_value(
                Some("spelling.correct"),
                Some(&correction.to_variant()),
            );
            first.append_item(&entry);
        }
        if corrections.is_empty() {
            // Nobody has this action, so it is only something to read.
            first.append(Some("No corrections"), Some("spelling.none"));
        }
        menu.append_section(None, &first);
        let second = gio::Menu::new();
        second.append(Some("Add to dictionary"), Some("spelling.learn"));
        menu.append_section(None, &second);
        for entries in USUAL {
            let section = gio::Menu::new();
            for (title, action) in entries {
                section.append(Some(title), Some(action));
            }
            menu.append_section(None, &section);
        }
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        describe::set_label(&popover, &format!("Spelling of “{word}”"));
        let weak = Rc::downgrade(self);
        let holding = Cell::new(Some(Holding::of(widget)));
        popover.connect_closed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.field.focus();
            }
            // GTK moves the focus once more when the menu is gone.
            if let Some(holding) = holding.take() {
                glib::timeout_add_local_once(Duration::from_millis(100), move || holding.end());
            }
        });
        let at = areas.first().map(|area| {
            let (x, y) = (area.x() as i32, area.y() as i32);
            gdk::Rectangle::new(x, y, area.width() as i32, area.height() as i32)
        });
        pop_at(popover.upcast_ref(), widget, at);
    }

    /// Where the word of the menu is now, if it is still the same.
    fn held(&self) -> Option<std::ops::Range<i32>> {
        let place = self.marks.borrow().held()?;
        (self.field.read(&place) == *self.word.borrow()).then_some(place)
    }

    fn correct(&self, text: &str) {
        if let Some(place) = self.held().filter(|_| self.field.is_editable()) {
            self.field.replace(&place, text);
        }
    }
}
