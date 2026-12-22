//! Short messages at the bottom of the window.

use std::cell::RefCell;
use std::rc::Rc;

/// Shows toasts. Use them for events; use a [`crate::Notice`] for a state that lasts.
#[derive(Clone, Debug)]
pub struct Toasts {
    overlay: adw::ToastOverlay,
    /// Only the latest change can be undone from a toast, so older ones go away.
    undo: Rc<RefCell<Option<adw::Toast>>>,
}

impl Toasts {
    pub fn new(overlay: &adw::ToastOverlay) -> Self {
        Self { overlay: overlay.clone(), undo: Rc::default() }
    }

    /// Something happened that needs no answer: "Link copied".
    pub fn info(&self, text: &str) {
        self.overlay.add_toast(self.build(text));
    }

    /// Something went wrong. Say what happened and what to do next. Stays longer.
    pub fn error(&self, text: &str) {
        let toast = self.build(text);
        toast.set_timeout(10);
        toast.set_priority(adw::ToastPriority::High);
        self.overlay.add_toast(toast);
    }

    /// A change that can be taken back: "Moved to In Review".
    pub fn undo(&self, text: &str, undo: impl Fn() + 'static) {
        self.dismiss_undo();
        let toast = self.build(text);
        toast.set_button_label(Some("Undo"));
        toast.connect_button_clicked(move |_| undo());
        self.undo.replace(Some(toast.clone()));
        self.overlay.add_toast(toast);
    }

    /// Hides the Undo toast, because the change was undone in another way.
    pub fn dismiss_undo(&self) {
        let old = self.undo.take();
        if let Some(old) = old {
            old.dismiss();
        }
    }

    fn build(&self, text: &str) -> adw::Toast {
        tracing::trace!("a toast");
        // Titles come from task names, which are not markup.
        adw::Toast::builder().title(text).use_markup(false).timeout(5).build()
    }
}
