//! Text that was written but not sent. It is kept on this computer until it is sent or thrown
//! away, so that closing the pane, switching tasks or a crash costs nothing.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use markup::Document;
use model::{CommentId, TaskId};
use serde::{Deserialize, Serialize};
use ui_kit::{LiveData, Saving, Signal, Subscription};

/// Changes this close together are saved once. Typing that never pauses is saved as often.
const PAUSE: Duration = Duration::from_millis(200);

/// Everything half-written for one task. Comments are in Wrike's markup.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TaskDrafts {
    pub comment: String,
    /// By the first comment of the thread.
    pub replies: BTreeMap<CommentId, String>,
    /// New text for comments that are there already.
    pub changes: BTreeMap<CommentId, String>,
    pub subtask: String,
    pub description: Option<DescriptionDraft>,
}

/// A description that is being edited.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct DescriptionDraft {
    /// The new description, in Wrike's markup.
    pub markup: String,
    /// The description it started from. If Wrike has another one by now, the user must know.
    pub base: String,
}

impl TaskDrafts {
    /// All of it, to use somewhere else.
    pub(crate) fn plain_text(&self) -> String {
        let description = self.description.iter().map(|draft| &draft.markup);
        let markup = description.chain([&self.comment]).chain(self.replies.values());
        let mut texts: Vec<_> = markup
            .chain(self.changes.values())
            .map(|markup| Document::parse(markup).plain_text())
            .collect();
        texts.push(self.subtask.clone());
        texts.retain(|text| !text.trim().is_empty());
        texts.join("\n\n")
    }

    fn tidy(&mut self) {
        self.replies.retain(|_, message| !message.is_empty());
        self.changes.retain(|_, message| !message.is_empty());
    }

    /// Fills what is empty here with what was saved earlier. Text typed since is newer. Of the
    /// comment both are kept, because nobody has seen yet that there was an older one.
    fn add_older(&mut self, older: Self) {
        self.comment = join(&older.comment, &self.comment);
        if self.subtask.is_empty() {
            self.subtask = older.subtask;
        }
        self.description = self.description.take().or(older.description);
        for (id, message) in older.replies {
            self.replies.entry(id).or_insert(message);
        }
        for (id, message) in older.changes {
            self.changes.entry(id).or_insert(message);
        }
    }
}

/// One text below the other, in Wrike's markup.
pub(crate) fn join(first: &str, second: &str) -> String {
    if first.is_empty() || second.is_empty() {
        return format!("{first}{second}");
    }
    format!("{first}<br />{second}")
}

#[derive(Default)]
struct Entry {
    drafts: TaskDrafts,
    /// Whether the saved drafts were read. Until then nothing may be written over them.
    read: bool,
}

/// The drafts of all tasks shown since the start. Clones share them.
#[derive(Clone)]
pub(crate) struct Drafts(Rc<Inner>);

struct Inner {
    data: LiveData,
    known: RefCell<HashMap<TaskId, Entry>>,
    changed: RefCell<BTreeSet<TaskId>>,
    /// Changes will be saved in a moment.
    waiting: Cell<bool>,
    trouble: Signal<Option<String>>,
}

fn key(task: TaskId) -> String {
    format!("draft/{}", task.0)
}

impl Drafts {
    pub(crate) fn new(data: &LiveData) -> Self {
        Self(Rc::new(Inner {
            data: data.clone(),
            known: RefCell::default(),
            changed: RefCell::default(),
            waiting: Cell::new(false),
            trouble: Signal::new(),
        }))
    }

    /// What is known without waiting.
    pub(crate) fn get(&self, task: TaskId) -> TaskDrafts {
        self.0.known.borrow().get(&task).map(|entry| entry.drafts.clone()).unwrap_or_default()
    }

    /// Reads what was saved, once per task.
    pub(crate) async fn read(&self, task: TaskId) -> TaskDrafts {
        let read = self.0.known.borrow().get(&task).is_some_and(|entry| entry.read);
        if !read {
            let saved = match self.0.data.backend().load_local(key(task)).await {
                Ok(saved) => saved,
                Err(error) => {
                    tracing::warn!(%error, "could not read drafts");
                    None
                }
            };
            let saved = saved.and_then(|text| {
                serde_json::from_str::<TaskDrafts>(&text)
                    .inspect_err(|error| tracing::warn!(%error, "a saved draft is damaged"))
                    .ok()
            });
            let mut known = self.0.known.borrow_mut();
            let entry = known.entry(task).or_default();
            // Another call may have been faster.
            if !entry.read {
                entry.read = true;
                entry.drafts.add_older(saved.unwrap_or_default());
            }
        }
        self.get(task)
    }

    /// Remembers a change at once and saves it in a moment.
    pub(crate) fn change(&self, task: TaskId, change: impl FnOnce(&mut TaskDrafts)) {
        {
            let mut known = self.0.known.borrow_mut();
            let entry = known.entry(task).or_default();
            let before = entry.drafts.clone();
            change(&mut entry.drafts);
            entry.drafts.tidy();
            if entry.drafts == before {
                return;
            }
        }
        self.0.changed.borrow_mut().insert(task);
        if self.0.waiting.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.0);
        glib::timeout_add_local_once(PAUSE, move || {
            if let Some(inner) = weak.upgrade() {
                inner.waiting.set(false);
                Self(inner).save();
            }
        });
    }

    /// Saves now, because the pane closes or the task changes.
    pub(crate) fn save(&self) {
        let changed = std::mem::take(&mut *self.0.changed.borrow_mut());
        for task in changed {
            let text = {
                let known = self.0.known.borrow();
                let Some(entry) = known.get(&task) else { continue };
                if !entry.read { None } else { serde_json::to_string(&entry.drafts).ok() }
            };
            let this = self.clone();
            let saving = Saving::begin();
            let Some(text) = text else {
                // Older drafts are still being read; they must not be overwritten.
                glib::spawn_future_local(async move {
                    this.read(task).await;
                    this.0.changed.borrow_mut().insert(task);
                    this.save();
                    saving.done();
                });
                continue;
            };
            let reply = self.0.data.backend().save_local(key(task), text);
            glib::spawn_future_local(async move {
                match reply.await {
                    Ok(()) => {
                        this.0.trouble.emit(&None);
                        saving.done();
                    }
                    Err(error) => {
                        saving.failed(&error.to_string());
                        tracing::error!(%error, "could not save a draft");
                        // Tried again with the next change.
                        this.0.changed.borrow_mut().insert(task);
                        this.0.trouble.emit(&Some(format!(
                            "What you are writing is not saved yet: {error}. Send it or copy it \
                             before you close the application."
                        )));
                    }
                }
            });
        }
    }

    /// Saving failed, or works again.
    pub(crate) fn on_trouble(&self, f: impl Fn(Option<&str>) + 'static) -> Subscription {
        self.0.trouble.connect(move |text| f(text.as_deref()))
    }
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    #[test]
    fn cap_comments__write_keeps_text_typed_before_the_old_draft_was_read() {
        let mut new = TaskDrafts { comment: "new".into(), ..TaskDrafts::default() };
        let old = TaskDrafts {
            comment: "old".into(),
            subtask: "Order seals".into(),
            replies: BTreeMap::from([(CommentId(1), "reply".into())]),
            ..TaskDrafts::default()
        };
        new.add_older(old);
        assert_eq!(new.comment, "old<br />new");
        assert_eq!(new.subtask, "Order seals");
        assert_eq!(new.replies[&CommentId(1)], "reply");
    }

    #[test]
    fn a_draft_of_an_older_version_still_reads() -> Result<(), serde_json::Error> {
        let drafts: TaskDrafts = serde_json::from_str(r#"{"comment":"hi","replies":{"7":"yes"}}"#)?;
        assert_eq!(drafts.comment, "hi");
        assert_eq!(drafts.replies[&CommentId(7)], "yes");
        Ok(())
    }
}
