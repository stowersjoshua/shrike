//! A task that was not finished: kept while it is entered, and brought back the next time.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use model::{ContactId, FolderId, StatusId, TaskId};
use serde::{Deserialize, Serialize};
use ui_kit::{Draft, Saving};

use super::Form;
use crate::dates::Entered;

/// Where a half-written task is kept. A subtask, and one that began with a title from elsewhere,
/// has a place of its own, or it would take the place of the other one.
pub(super) fn draft_key(draft: &Draft) -> String {
    match draft.parent {
        Some(parent) => format!("draft/new-task/{}", parent.0),
        None if draft.title.trim().is_empty() => "draft/new-task".to_owned(),
        None => "draft/new-task/titled".to_owned(),
    }
}

/// What was entered into a dialog that was closed without creating the task.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Unfinished {
    title: String,
    /// In Wrike's markup.
    description: String,
    /// `None` in one that an earlier version saved.
    chosen: Option<Chosen>,
}

/// Everything besides the text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Chosen {
    folder: Option<FolderId>,
    parent: Option<TaskId>,
    status: Option<StatusId>,
    assignees: Vec<ContactId>,
    dates: Entered,
}

impl Form {
    /// Brings back an unfinished task, and finds the title of the parent.
    pub(super) fn restore(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let saved = this.data.backend().load_local(this.key.clone()).await.ok().flatten();
            let saved: Unfinished =
                saved.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
            if !this.entered.get() && saved != Unfinished::default() {
                this.bring_back(saved);
            }
            this.name_parent();
        });
    }

    fn bring_back(self: &Rc<Self>, saved: Unfinished) {
        let before = self.unfinished();
        // A title from elsewhere is newer than the one that was saved.
        if self.title.text().trim().is_empty() {
            self.title.set_text(&saved.title);
            self.title.set_position(-1);
            self.brought_back.set(true);
        }
        self.description.set_markup(&saved.description);
        if let Some(chosen) = saved.chosen {
            let catalog = self.data.catalog();
            let mut choices = self.choices.borrow_mut();
            // It may be gone since.
            if let Some(folder) = chosen.folder.filter(|id| catalog.folders.contains_key(id)) {
                choices.folder = Some(folder);
            }
            choices.parent = chosen.parent.map(|id| (id, "…".to_owned()));
            choices.status = chosen.status;
            choices.assignees = chosen.assignees;
            choices.drop_foreign_status(&catalog);
            drop(choices);
            self.dates.show(chosen.dates);
        }
        self.show_choices();
        if self.unfinished() != before {
            self.say(Some("Here is what you had not finished."), true);
        }
    }

    /// Finds the title of the parent, of which only the id is known at first.
    pub(super) fn name_parent(self: &Rc<Self>) {
        let Some((id, _)) = self.choices.borrow().parent.clone() else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let title = match this.data.backend().detail(id).await {
                Ok(detail) => detail.task.title,
                Err(_) => "Unknown task".to_owned(),
            };
            if let Some((now, name)) = &mut this.choices.borrow_mut().parent
                && *now == id
            {
                *name = title;
            }
            this.show_choices();
        });
    }

    pub(super) fn unfinished(&self) -> Unfinished {
        let choices = self.choices.borrow();
        Unfinished {
            title: self.title.text().trim().to_owned(),
            description: self.description.markup(),
            chosen: Some(Chosen {
                folder: choices.folder,
                parent: choices.parent.as_ref().map(|(id, _)| *id),
                status: choices.status,
                assignees: choices.assignees.clone(),
                dates: self.dates.entered(),
            }),
        }
    }

    /// Shows a choice of the user and keeps it.
    pub(super) fn chose(self: &Rc<Self>) {
        self.show_choices();
        self.changed();
    }

    pub(super) fn changed(self: &Rc<Self>) {
        self.create.set_sensitive(!self.title.text().trim().is_empty());
        self.trouble.set(None);
        if self.entered.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
            if let Some(this) = weak.upgrade() {
                this.save();
            }
        });
    }

    pub(super) fn save(&self) {
        // Nothing was entered, so nothing is different.
        if !self.entered.take() {
            return;
        }
        let mut now = self.unfinished();
        if now == *self.untouched.borrow() {
            now = Unfinished::default();
        }
        let Ok(text) = serde_json::to_string(&now) else { return };
        let reply = self.data.backend().save_local(self.key.clone(), text);
        let trouble = self.trouble.clone();
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            if let Err(error) = reply.await {
                tracing::error!(%error, "could not save an unfinished task");
                trouble.set(Some(&format!("What you typed is not saved yet: {error}.")));
                saving.failed(&error.to_string());
            }
        });
    }
}
