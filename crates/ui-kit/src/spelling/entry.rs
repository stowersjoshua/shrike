//! Entries: a mark is an attribute of the text on screen, which GTK keeps apart from the text.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gtk::glib;
use gtk::graphene::{Point, Rect};
use gtk::pango;
use gtk::prelude::*;

use super::checker::{Field, Inner};
use super::marks::difference;
use super::{SpellChecker, Spelling};
use crate::Palette;

struct Entry(glib::WeakRef<gtk::Text>);

impl SpellChecker {
    /// Checks an entry of one line, for as long as it exists.
    pub fn watch_entry(entry: &impl IsA<gtk::Editable>, spelling: &Spelling) {
        let entry = entry.upcast_ref::<gtk::Editable>();
        // An entry has the real field inside.
        let inner = entry.delegate().unwrap_or_else(|| entry.clone());
        let Ok(text) = inner.downcast::<gtk::Text>() else { return };
        let field = Entry(text.downgrade());
        let this = Self::new(spelling, text.upcast_ref(), field);
        let known = RefCell::new(text.text().to_string());
        // The signal keeps the checker alive as long as the entry.
        let checker = this.0.clone();
        text.connect_changed(move |text| {
            let new = text.text().to_string();
            let old = known.replace(new.clone());
            checker.edited(&old, &new);
        });
        let weak = Rc::downgrade(&this.0);
        text.connect_cursor_position_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.cursor_moved();
            }
        });
    }
}

impl Inner {
    /// An entry only says that something is different, not what.
    fn edited(&self, old: &str, new: &str) {
        if !self.field.widget().is_some_and(|widget| widget.has_focus()) {
            self.replaced(old, new);
            return;
        }
        if let Some((at, removed, added)) = difference(old, new) {
            self.changed(at, removed, added);
        }
    }
}

impl Entry {
    fn text(&self) -> String {
        self.0.upgrade().map(|text| text.text().to_string()).unwrap_or_default()
    }
}

fn count(place: i32) -> usize {
    usize::try_from(place).unwrap_or_default()
}

/// Where a character starts, in bytes.
fn byte(text: &str, place: i32) -> usize {
    text.char_indices().nth(count(place)).map_or(text.len(), |(at, _)| at)
}

impl Field for Entry {
    fn widget(&self) -> Option<gtk::Widget> {
        self.0.upgrade().map(|text| text.upcast())
    }

    fn length(&self) -> i32 {
        self.0.upgrade().map_or(0, |text| i32::from(text.text_length()))
    }

    fn cursor(&self) -> i32 {
        self.0.upgrade().map_or(0, |text| text.position())
    }

    fn is_editable(&self) -> bool {
        self.0.upgrade().is_some_and(|text| text.is_editable())
    }

    fn read(&self, place: &Range<i32>) -> String {
        let length = count(place.end - place.start);
        self.text().chars().skip(count(place.start)).take(length).collect()
    }

    /// One line is short enough to look at all of it.
    fn widen(&self, _: Range<i32>) -> Range<i32> {
        0..self.length()
    }

    fn areas(&self, place: &Range<i32>) -> Vec<Rect> {
        let Some(text) = self.0.upgrade() else { return Vec::new() };
        let (start, end) = (count(place.start), count(place.end));
        let (start, _) = text.compute_cursor_extents(start);
        let (end, _) = text.compute_cursor_extents(end);
        let left = start.x().min(end.x());
        let width = (start.x() - end.x()).abs();
        vec![Rect::new(left, start.y(), width, start.height())]
    }

    fn find(&self, words: &[Range<i32>], point: &Point) -> Option<Range<i32>> {
        let is_there =
            |word: &&Range<i32>| self.areas(word).iter().any(|area| area.contains_point(point));
        words.iter().find(is_there).cloned()
    }

    fn show(&self, marks: &[Range<i32>]) {
        let Some(field) = self.0.upgrade() else { return };
        let (text, color) = (self.text(), Palette::current().error);
        let part = |part: f32| (part * f32::from(u16::MAX)) as u16;
        let attributes = pango::AttrList::new();
        for place in marks {
            let color = pango::AttrColor::new_underline_color(
                part(color.red()),
                part(color.green()),
                part(color.blue()),
            );
            let line = pango::AttrInt::new_underline(pango::Underline::Error);
            for mut attribute in [pango::Attribute::from(color), line.into()] {
                let at = |place| u32::try_from(byte(&text, place)).unwrap_or(u32::MAX);
                attribute.set_start_index(at(place.start));
                attribute.set_end_index(at(place.end));
                attributes.insert(attribute);
            }
        }
        field.set_attributes((!marks.is_empty()).then_some(&attributes));
    }

    fn replace(&self, place: &Range<i32>, text: &str) {
        let Some(field) = self.0.upgrade() else { return };
        field.select_region(place.start, place.end);
        // What an input method writes takes the place of the selection in one step to undo.
        // Everything else that can be called from outside makes two.
        let controllers = field.observe_controllers();
        let keys = (0..controllers.n_items())
            .filter_map(|at| controllers.item(at).and_downcast::<gtk::EventControllerKey>())
            .find_map(|keys| keys.im_context());
        match keys {
            Some(input) => input.emit_by_name::<()>("commit", &[&text]),
            None => {
                field.delete_selection();
                let mut at = field.position();
                field.insert_text(text, &mut at);
                field.set_position(at);
            }
        }
    }

    fn focus(&self) {
        if let Some(text) = self.0.upgrade() {
            text.grab_focus_without_selecting();
        }
    }
}
