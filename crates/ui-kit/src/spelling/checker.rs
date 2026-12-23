//! Checks one field: what to ask, when, and what to show of the answers.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::ops::Range;
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::{accessible, glib};

use super::marks::Marks;
use super::view::Drawn;
use super::{Spelling, menu};
use crate::{Palette, Preedit, describe};

/// The pause in typing after which it is checked.
const PAUSE: Duration = Duration::from_millis(300);
/// How many characters to check at a time. Reading them takes far less than a frame.
const PART: i32 = 8_000;
/// Room for drawing and for the next key before the next part.
const BETWEEN: Duration = Duration::from_millis(10);
/// Words do not get longer than this. Without a limit, a text without spaces would be read whole.
pub(super) const LONGEST_WORD: usize = 1_000;

/// What a checker has to know about its field. Places are counted in characters.
pub(super) trait Field {
    /// `None` once it is gone.
    fn widget(&self) -> Option<gtk::Widget>;
    fn length(&self) -> i32;
    fn cursor(&self) -> i32;
    fn is_editable(&self) -> bool;
    /// The text between two places, with [`model::NO_TEXT`] for each character not to look at.
    fn read(&self, place: &Range<i32>) -> String;
    /// The next character that is a space, or the end of the text, in both directions.
    fn widen(&self, place: Range<i32>) -> Range<i32>;
    /// Where a word is, in coordinates of the widget. More than one if it is broken.
    fn areas(&self, place: &Range<i32>) -> Vec<Rect>;
    /// The word under this point of the widget.
    fn find(&self, words: &[Range<i32>], point: &Point) -> Option<Range<i32>>;
    fn show(&self, marks: &[Range<i32>]);
    /// One step to undo.
    fn replace(&self, place: &Range<i32>, text: &str);
    /// Takes the keyboard without selecting anything.
    fn focus(&self);
}

/// Checks the spelling in one text view or entry for as long as that exists. It belongs to the
/// widget; there is nothing to keep.
#[derive(Clone)]
pub struct SpellChecker(pub(super) Rc<Inner>);

pub(super) struct Inner {
    this: Weak<Inner>,
    pub spelling: Spelling,
    pub field: Box<dyn Field>,
    pub marks: RefCell<Marks>,
    pub preedit: Preedit,
    /// The marks that can be seen.
    pub shown: RefCell<Vec<Range<i32>>>,
    pub drawn: Drawn,
    /// Where the user typed last, until the cursor leaves the word.
    typed: RefCell<Option<Range<i32>>>,
    /// The whole text is being replaced.
    pub is_filling: Cell<bool>,
    count: Cell<u64>,
    /// The word whose menu is open.
    pub word: RefCell<String>,
}

impl fmt::Debug for SpellChecker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpellChecker").field("marks", &self.0.marks).finish_non_exhaustive()
    }
}

impl SpellChecker {
    pub(super) fn new(
        spelling: &Spelling,
        widget: &gtk::Widget,
        field: impl Field + 'static,
    ) -> Self {
        let this = Self(Rc::new_cyclic(|this| Inner {
            this: this.clone(),
            spelling: spelling.clone(),
            field: Box::new(field),
            marks: RefCell::default(),
            preedit: Preedit::of(widget),
            shown: RefCell::default(),
            drawn: Drawn::default(),
            typed: RefCell::default(),
            is_filling: Cell::new(false),
            count: Cell::new(0),
            word: RefCell::default(),
        }));
        let weak = this.0.this.clone();
        let again = move || {
            if let Some(this) = weak.upgrade() {
                this.start();
            }
        };
        spelling.on_change(again).tie(widget);
        let weak = this.0.this.clone();
        let paint = move || {
            if let Some(this) = weak.upgrade() {
                this.field.show(&this.shown.borrow());
            }
        };
        Palette::on_change(paint).tie(widget);
        let focus = gtk::EventControllerFocus::new();
        let weak = this.0.this.clone();
        focus.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.typed.replace(None);
                this.refresh();
            }
        });
        widget.add_controller(focus);
        let weak = this.0.this.clone();
        describe::set_parts(widget, move || {
            weak.upgrade().map(|this| this.parts()).unwrap_or_default()
        });
        menu::connect(&this.0, widget);
        this.0.start();
        this
    }

    /// Runs `fill`, which puts another text in place of the whole. The marks of what stays the
    /// same stay as well.
    pub fn replace_all(&self, fill: impl FnOnce()) {
        let this = &self.0;
        let before = this.field.read(&(0..this.field.length()));
        this.is_filling.set(true);
        fill();
        this.is_filling.set(false);
        this.replaced(&before, &this.field.read(&(0..this.field.length())));
    }

    /// The text is the same, but another part of it is code or a mention now.
    pub fn look_again(&self, place: Range<i32>) {
        self.0.marks.borrow_mut().look_again(place);
        self.0.soon();
    }
}

impl Inner {
    /// Everything has to be checked, or nothing if it is switched off.
    fn start(&self) {
        if self.spelling.is_active() {
            self.marks.borrow_mut().look_again(0..self.field.length());
            self.soon();
        } else {
            self.marks.borrow_mut().clear();
            self.refresh();
        }
    }

    /// The user or the code changed a part of the text.
    pub fn changed(&self, at: i32, removed: i32, text: &str) {
        if self.is_filling.get() {
            return;
        }
        self.marks.borrow_mut().change(at, removed, text);
        let end = at + i32::try_from(text.chars().count()).unwrap_or_default();
        self.typed.replace(Some(at..end));
        self.soon();
        // The text is not finished yet when this is called, so nothing can be read from it.
        let weak = self.this.clone();
        glib::idle_add_local_full(glib::Priority::HIGH, move || {
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
            glib::ControlFlow::Break
        });
    }

    /// Another text took the place of the whole.
    pub fn replaced(&self, before: &str, after: &str) {
        self.marks.borrow_mut().replace(before, after);
        self.typed.replace(None);
        self.soon();
        self.refresh();
    }

    pub fn cursor_moved(&self) {
        if self.is_filling.get() {
            return;
        }
        let typed = self.typed.borrow().clone();
        if let Some(typed) = typed
            && !self.is_in_word(self.field.cursor(), &typed)
        {
            self.typed.replace(None);
            self.refresh();
        }
    }

    /// Whether what was typed belongs to the word at the cursor. A space ends it, also if the
    /// cursor then goes back.
    fn is_in_word(&self, cursor: i32, typed: &Range<i32>) -> bool {
        let both = cursor.min(typed.start)..cursor.max(typed.end);
        both.end - both.start < 100 && !self.field.read(&both).contains(char::is_whitespace)
    }

    fn soon(&self) {
        let count = self.count.get() + 1;
        self.count.set(count);
        let weak = self.this.clone();
        glib::timeout_add_local_once(PAUSE, move || {
            if let Some(this) = weak.upgrade()
                && this.count.get() == count
            {
                this.next();
            }
        });
    }

    /// Asks about the next part.
    fn next(&self) {
        if !self.spelling.is_active() || self.marks.borrow().is_asking() {
            return;
        }
        if self.preedit.is_active() {
            // What is on screen is not in the text yet.
            self.soon();
            return;
        }
        let Some(place) = self.marks.borrow().next(PART) else { return };
        let place = self.field.widen(place);
        let text = self.field.read(&place);
        self.marks.borrow_mut().ask(place);
        let reply = self.spelling.backend().misspelled(text.clone());
        let weak = self.this.clone();
        glib::spawn_future_local(async move {
            let wrong = reply.await.unwrap_or_else(|error| {
                tracing::debug!(%error, "spelling was not checked");
                Vec::new()
            });
            let Some(this) = weak.upgrade() else { return };
            let is_new = this.marks.borrow_mut().answer(&in_characters(&text, &wrong));
            if is_new {
                this.refresh();
            }
            // Not when idle: a computer that is busy drawing would never get there.
            glib::timeout_add_local_once(BETWEEN, move || {
                if let Some(this) = weak.upgrade() {
                    this.next();
                }
            });
        });
    }

    /// Shows all marks but the one of the word that is being typed.
    fn refresh(&self) {
        let is_typing = self.typed.borrow().is_some() || self.preedit.is_active();
        let cursor = self.field.cursor();
        let is_typed = |word: &Range<i32>| is_typing && word.start <= cursor && cursor <= word.end;
        let marks = self.marks.borrow();
        let shown: Vec<_> = marks.wrong().iter().filter(|word| !is_typed(word)).cloned().collect();
        drop(marks);
        if *self.shown.borrow() == shown {
            return;
        }
        if let Some(widget) = self.field.widget() {
            let state = match shown.is_empty() {
                true => gtk::AccessibleInvalidState::False,
                false => gtk::AccessibleInvalidState::Spelling,
            };
            widget.update_state(&[accessible::State::Invalid(state)]);
        }
        self.field.show(&shown);
        self.shown.replace(shown);
    }

    /// So that test scripts find a mark and the text dump has it.
    fn parts(&self) -> Vec<describe::Part> {
        let part = |place: &Range<i32>| {
            Some(describe::Part {
                kind: "misspelled",
                label: self.field.read(place),
                state: String::new(),
                bounds: *self.field.areas(place).first()?,
            })
        };
        self.shown.borrow().iter().filter_map(part).collect()
    }
}

/// From bytes to characters. Both are in order.
fn in_characters(text: &str, places: &[Range<usize>]) -> Vec<Range<i32>> {
    let (mut byte, mut character) = (0, 0);
    let mut count = |to: usize| {
        let more = text.get(byte..to).map_or(0, |part| part.chars().count());
        byte = to;
        character += i32::try_from(more).unwrap_or_default();
        character
    };
    places.iter().map(|place| count(place.start)..count(place.end)).collect()
}

#[cfg(test)]
mod tests {
    use super::in_characters;

    #[test]
    fn bytes_become_characters() {
        let text = "Größe wurd ä buoi";
        assert_eq!(in_characters(text, &[8..12, 16..20]), [6..10, 13..17]);
        assert_eq!(in_characters(text, &[]), []);
    }
}
