//! What is typed for a new task and not created yet. It is kept on this computer, for each folder
//! and group, until the task is created or the text is thrown away.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use model::query::Key;
use model::{FolderId, Property};
use ui_kit::{LiveData, Saving, Signal, Subscription};

/// Changes this close together are saved once. Typing that never pauses is saved as often.
const PAUSE: Duration = Duration::from_millis(200);

/// The row that a text was typed into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    folder: FolderId,
    group: String,
}

impl Slot {
    /// `by` is what the table is grouped by. The name of the group is stored, so it stays the same
    /// between versions.
    pub fn new(folder: FolderId, by: Option<Property>, key: Option<&Key>) -> Self {
        let by = match by {
            None => String::new(),
            Some(Property::Field(id)) => format!("field-{}/", id.0),
            Some(other) => format!("{other:?}/").to_lowercase(),
        };
        let key = match key {
            None => "all".to_owned(),
            Some(Key::Status(id)) => id.0.to_string(),
            Some(Key::Person(id)) => id.0.to_string(),
            Some(Key::Folder(id)) => id.0.to_string(),
            Some(Key::Importance(level)) => format!("{level:?}").to_lowercase(),
            Some(Key::When(when)) => format!("{when:?}").to_lowercase(),
            Some(Key::Month(first)) => first.to_string(),
            Some(Key::Minutes(minutes)) => minutes.to_string(),
            Some(Key::Checkbox(on)) => on.to_string(),
            Some(Key::Text(text)) => format!("={text}"),
            Some(Key::Empty) => "none".to_owned(),
        };
        Self { folder, group: format!("{by}{key}") }
    }
}

/// The texts of one folder, by group.
type Texts = BTreeMap<String, String>;

#[derive(Debug, Default)]
struct Entry {
    texts: Texts,
    /// Whether the saved texts were read. Until then nothing may be written over them.
    read: bool,
}

/// The drafts of all folders shown since the start. Clones share them.
#[derive(Clone, Debug)]
pub struct Drafts(Rc<Inner>);

#[derive(Debug)]
struct Inner {
    data: LiveData,
    known: RefCell<HashMap<FolderId, Entry>>,
    changed: RefCell<BTreeSet<FolderId>>,
    /// Changes will be saved in a moment.
    waiting: Cell<bool>,
    trouble: Signal<String>,
}

fn place(folder: FolderId) -> String {
    format!("draft/table/{}", folder.0)
}

impl Drafts {
    pub fn new(data: &LiveData) -> Self {
        Self(Rc::new(Inner {
            data: data.clone(),
            known: RefCell::default(),
            changed: RefCell::default(),
            waiting: Cell::new(false),
            trouble: Signal::new(),
        }))
    }

    /// What is known without waiting.
    pub fn get(&self, slot: &Slot) -> Option<String> {
        let known = self.0.known.borrow();
        known.get(&slot.folder)?.texts.get(&slot.group).filter(|text| !text.is_empty()).cloned()
    }

    /// Reads what was saved, once per folder. Text that was typed since is newer.
    pub async fn read(&self, folder: FolderId) -> Result<(), String> {
        let is_read = |entry: &Entry| entry.read;
        if self.0.known.borrow().get(&folder).is_some_and(is_read) {
            return Ok(());
        }
        let saved = self.0.data.backend().load_local(place(folder)).await;
        let saved = saved.map_err(|error| {
            tracing::warn!(%error, "could not read new tasks that were not finished");
            error.to_string()
        })?;
        let mut texts = saved.map_or_else(Texts::new, |text| {
            serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, "new tasks that were not finished are damaged");
                Texts::new()
            })
        });
        let mut known = self.0.known.borrow_mut();
        let entry = known.entry(folder).or_default();
        // Another call may have been faster.
        if !entry.read {
            entry.read = true;
            texts.append(&mut entry.texts);
            texts.retain(|_, text| !text.is_empty());
            entry.texts = texts;
        }
        Ok(())
    }

    /// Remembers a text at once and saves it in a moment. An empty one is forgotten.
    pub fn set(&self, slot: &Slot, text: &str) {
        let text = if text.trim().is_empty() { "" } else { text };
        {
            let mut known = self.0.known.borrow_mut();
            let entry = known.entry(slot.folder).or_default();
            if entry.texts.get(&slot.group).map_or("", String::as_str) == text {
                return;
            }
            if text.is_empty() && entry.read {
                entry.texts.remove(&slot.group);
            } else {
                // An empty one takes the place of what is still being read.
                entry.texts.insert(slot.group.clone(), text.to_owned());
            }
        }
        self.0.changed.borrow_mut().insert(slot.folder);
        if self.0.waiting.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        glib::timeout_add_local_once(PAUSE, move || {
            if let Some(inner) = weak.upgrade() {
                Self(inner).save();
            }
        });
    }

    /// Saves now, because the view goes out of sight, maybe with the window.
    pub fn save(&self) {
        self.0.waiting.set(false);
        for folder in std::mem::take(&mut *self.0.changed.borrow_mut()) {
            let this = self.clone();
            // From here on, so that quitting right now waits for it.
            let saving = Saving::begin();
            glib::spawn_future_local(async move {
                match this.store(folder).await {
                    Ok(()) => saving.done(),
                    Err(error) => {
                        saving.failed(&error);
                        // Tried again with the next change.
                        this.0.changed.borrow_mut().insert(folder);
                        this.0.trouble.emit(&format!("Not saved yet: {error}"));
                    }
                }
            });
        }
    }

    async fn store(&self, folder: FolderId) -> Result<(), String> {
        self.read(folder).await?;
        let text = {
            let known = self.0.known.borrow();
            let Some(entry) = known.get(&folder) else { return Ok(()) };
            serde_json::to_string(&entry.texts).map_err(|error| error.to_string())?
        };
        let reply = self.0.data.backend().save_local(place(folder), text);
        reply.await.map_err(|error| {
            tracing::error!(%error, "could not save a new task that is not finished");
            error.to_string()
        })
    }

    /// Something could not be saved, and why.
    pub fn on_trouble(&self, f: impl Fn(&String) + 'static) -> Subscription {
        self.0.trouble.connect(f)
    }
}
