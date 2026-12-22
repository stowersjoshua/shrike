//! Input methods write a word in steps, for example for accents or Chinese. Until it is finished,
//! keys such as Enter and Escape are for the input method and not for the editor around it.

use std::cell::Cell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

/// Knows whether a word is half-written in a text field.
#[derive(Clone, Debug, Default)]
pub struct Preedit(Rc<Cell<bool>>);

impl Preedit {
    /// Watches a text view or an entry. Ask it first in a key handler that sees keys before the
    /// field does.
    pub fn of(field: &impl IsA<gtk::Widget>) -> Self {
        let this = Self::default();
        let field = field.upcast_ref::<gtk::Widget>();
        // An entry has the real field inside.
        let inner = field.downcast_ref::<gtk::Editable>().and_then(gtk::Editable::delegate);
        let inner = inner.map_or_else(|| field.clone(), |inner| inner.upcast());
        if inner.is::<gtk::TextView>() || inner.is::<gtk::Text>() {
            let active = this.0.clone();
            inner.connect_closure(
                "preedit-changed",
                false,
                glib::closure_local!(move |_: &gtk::Widget, text: &str| {
                    active.set(!text.is_empty());
                }),
            );
        }
        this
    }

    pub fn is_active(&self) -> bool {
        self.0.get()
    }
}
