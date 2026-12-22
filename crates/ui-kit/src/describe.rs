//! Names for screen readers that the screenshot tool can read back.
//!
//! GTK lets a widget set its accessible label but not ask for it. Setting it here does both, so
//! what `xtask shot` writes in its text dump is what a screen reader hears.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use gtk::graphene::Rect;
use gtk::prelude::*;
use gtk::{accessible, glib};

/// Something a canvas draws that is not a widget: a bar, a card, a marker.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// What it is, such as "bar". With the label it is the address in test scripts: `bar:Title`.
    pub kind: &'static str,
    pub label: String,
    /// Extra facts for the dump, such as "14 Jan to 28 Jan, selected".
    pub state: String,
    /// In the coordinates of the widget.
    pub bounds: Rect,
}

#[derive(Clone, Default)]
struct Entry {
    label: Option<String>,
    parts: Option<Rc<dyn Fn() -> Vec<Part>>>,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Entry({:?})", self.label)
    }
}

type Known = HashMap<usize, (glib::WeakRef<gtk::Widget>, Entry)>;

thread_local! {
    static KNOWN: RefCell<Known> = RefCell::default();
}

fn change(widget: &gtk::Widget, change: impl FnOnce(&mut Entry)) {
    KNOWN.with_borrow_mut(|known| {
        // Addresses are reused, so forget widgets that are gone before the table grows.
        if known.len() == known.capacity() {
            known.retain(|_, (widget, _)| widget.upgrade().is_some());
        }
        let entry = known
            .entry(widget.as_ptr() as usize)
            .or_insert_with(|| (widget.downgrade(), Entry::default()));
        if entry.0.upgrade().is_none() {
            *entry = (widget.downgrade(), Entry::default());
        }
        change(&mut entry.1);
    });
}

fn find(widget: &gtk::Widget) -> Option<Entry> {
    KNOWN.with_borrow(|known| {
        let (alive, entry) = known.get(&(widget.as_ptr() as usize))?;
        alive.upgrade().map(|_| entry.clone())
    })
}

/// Sets the accessible label of a widget without visible text.
pub fn set_label(widget: &impl IsA<gtk::Widget>, label: &str) {
    let widget = widget.upcast_ref::<gtk::Widget>();
    widget.update_property(&[accessible::Property::Label(label)]);
    change(widget, |entry| entry.label = Some(label.to_owned()));
}

/// Tells test scripts and the text dump what a canvas draws. Called only when they ask.
pub fn set_parts(widget: &impl IsA<gtk::Widget>, parts: impl Fn() -> Vec<Part> + 'static) {
    change(widget.upcast_ref(), |entry| entry.parts = Some(Rc::new(parts)));
}

/// The label set with [`set_label`].
pub fn label(widget: &impl IsA<gtk::Widget>) -> Option<String> {
    find(widget.upcast_ref())?.label
}

/// What a canvas says it draws.
pub fn parts(widget: &impl IsA<gtk::Widget>) -> Vec<Part> {
    find(widget.upcast_ref()).and_then(|entry| entry.parts).map(|parts| parts()).unwrap_or_default()
}
