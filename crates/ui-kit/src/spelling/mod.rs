//! Marks words that are spelled wrong while they are written, and offers others in their menu.
//!
//! A mark is not a part of the text: it is drawn over a text view, and shown with attributes in
//! an entry. So it is never saved, copied or undone. The backend does the checking, in parts and
//! away from the main thread, a moment after the last key.

mod checker;
mod entry;
mod marks;
mod menu;
mod view;

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use model::{Backend, BackendError, Dictionaries};

pub use checker::SpellChecker;
pub use view::SpelledView;

use crate::{Saving, Signal, Subscription};

/// Where the switch is kept. Without a word it is on.
const SWITCH: &str = "check-spelling";

/// Whether and how spelling is checked, for all fields together. Get it from
/// [`LiveData::spelling`](crate::LiveData::spelling).
#[derive(Clone)]
pub struct Spelling(Rc<Inner>);

struct Inner {
    backend: Arc<dyn Backend>,
    /// `None` until the saved choice is there.
    is_on: Cell<Option<bool>>,
    is_loading: Cell<bool>,
    in_use: RefCell<Option<Vec<String>>>,
    changed: Signal<()>,
    problem: Signal<String>,
}

impl Spelling {
    pub(crate) fn new(backend: Arc<dyn Backend>) -> Self {
        Self(Rc::new(Inner {
            backend,
            is_on: Cell::new(None),
            is_loading: Cell::new(false),
            in_use: RefCell::default(),
            changed: Signal::new(),
            problem: Signal::new(),
        }))
    }

    pub(crate) fn backend(&self) -> &Arc<dyn Backend> {
        &self.0.backend
    }

    /// Whether to check now. The first question asks for the saved choice, and
    /// [`Self::on_change`] tells when it is there.
    pub(crate) fn is_active(&self) -> bool {
        if self.0.is_on.get().is_none() && !self.0.is_loading.replace(true) {
            let this = self.clone();
            glib::spawn_future_local(async move {
                this.is_on().await;
                this.0.changed.emit(&());
            });
        }
        self.0.is_on.get() == Some(true)
    }

    /// The switch in the preferences.
    pub async fn is_on(&self) -> bool {
        if let Some(is_on) = self.0.is_on.get() {
            return is_on;
        }
        let saved = self.0.backend.load_local(SWITCH.to_owned()).await;
        let saved = saved.inspect_err(|error| tracing::warn!(%error, "is spelling to be checked?"));
        let is_on = saved.ok().flatten().is_none_or(|text| text != "false");
        // Somebody may have been quicker.
        self.0.is_on.set(Some(self.0.is_on.get().unwrap_or(is_on)));
        self.0.is_on.get() == Some(true)
    }

    /// Applies at once. The error means that it will be forgotten.
    pub async fn set_on(&self, is_on: bool) -> Result<(), BackendError> {
        self.0.is_on.set(Some(is_on));
        let saving = Saving::begin();
        let saved = self.0.backend.save_local(SWITCH.to_owned(), is_on.to_string());
        self.0.changed.emit(&());
        let saved = saved.await;
        saving.done();
        saved
    }

    /// For the preferences. If one was installed just now, it is used from now on.
    pub async fn dictionaries(&self) -> Result<Dictionaries, BackendError> {
        let found = self.0.backend.dictionaries().await?;
        let before = self.0.in_use.replace(Some(found.in_use.clone()));
        // Also the first time, because a text may have been checked without it.
        if before.as_ref() != Some(&found.in_use) {
            self.0.changed.emit(&());
        }
        Ok(found)
    }

    /// Everything has to be checked again, or nothing any more.
    pub(crate) fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.0.changed.connect(move |()| f())
    }

    /// Something went wrong that the user has to know, in words for them.
    pub fn on_problem(&self, f: impl Fn(&str) + 'static) -> Subscription {
        self.0.problem.connect(move |problem| f(problem))
    }

    pub(crate) fn learn(&self, word: String) {
        let (this, saving) = (self.clone(), Saving::begin());
        glib::spawn_future_local(async move {
            match this.0.backend.learn_word(word.clone()).await {
                Ok(()) => this.0.changed.emit(&()),
                Err(error) => {
                    let problem = format!("“{word}” was not added to the dictionary: {error}");
                    this.0.problem.emit(&problem);
                }
            }
            saving.done();
        });
    }
}

impl fmt::Debug for Spelling {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spelling").field("is_on", &self.0.is_on).finish_non_exhaustive()
    }
}
