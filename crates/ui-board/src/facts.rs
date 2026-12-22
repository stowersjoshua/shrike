//! What a card shows about its task.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use model::query::{Context, When};
use model::{Color, Contact, Importance, Property, SyncState, Task, TaskId};
use ui_kit::{Avatars, LiveData, format};

/// Everything a card draws, ready to use.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub id: TaskId,
    pub title: String,
    /// The first few people, and how many more there are.
    pub people: Vec<Contact>,
    pub more_people: usize,
    pub due: Option<Due>,
    pub importance: Importance,
    /// Name and color, unless the column already says it.
    pub status: Option<(String, Color)>,
    /// The task this is a subtask of.
    pub parent: Option<String>,
    /// Done and all.
    pub subtasks: Option<(usize, usize)>,
    /// Those known here; see [`Task::comment_count`].
    pub comments: usize,
    pub sync: SyncState,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Due {
    pub text: String,
    pub overdue: bool,
}

impl Facts {
    /// Whether there is anything to show below the title.
    pub fn has_details(&self) -> bool {
        !self.people.is_empty()
            || self.due.is_some()
            || self.importance != Importance::Normal
            || self.status.is_some()
            || self.parent.is_some()
            || self.subtasks.is_some()
            || self.comments > 0
            || self.sync != SyncState::Synced
    }

    /// The card as a sentence, for screen readers.
    pub fn sentence(&self) -> String {
        let mut parts = vec![self.title.clone()];
        parts.extend(self.status.as_ref().map(|(name, _)| name.clone()));
        if let Some(due) = &self.due {
            let word = if due.overdue { "overdue since" } else { "due" };
            parts.push(format!("{word} {}", due.text));
        }
        match self.importance {
            Importance::High => parts.push("high importance".into()),
            Importance::Low => parts.push("low importance".into()),
            Importance::Normal => {}
        }
        if !self.people.is_empty() {
            let mut names: Vec<_> = self.people.iter().map(|p| p.name.clone()).collect();
            if self.more_people > 0 {
                names.push(format!("{} more", self.more_people));
            }
            parts.push(format!("assigned to {}", names.join(", ")));
        }
        parts.extend(self.parent.as_ref().map(|parent| format!("subtask of {parent}")));
        if let Some((done, all)) = self.subtasks {
            parts.push(format!("{done} of {} done", format::count(all, "subtask")));
        }
        if self.comments > 0 {
            parts.push(format::count(self.comments, "comment"));
        }
        match self.sync {
            SyncState::Synced => {}
            SyncState::Pending => parts.push("not sent yet".into()),
            SyncState::NeedsAttention => parts.push("a change failed".into()),
        }
        parts.join(", ")
    }
}

/// Collects [`Facts`]. Holds what cannot be read from the task alone.
#[derive(Debug)]
pub struct Source {
    data: LiveData,
    by: Cell<Property>,
    subtasks: RefCell<HashMap<TaskId, (usize, usize)>>,
}

impl Source {
    pub fn new(data: &LiveData) -> Self {
        Self { data: data.clone(), by: Cell::new(Property::Status), subtasks: RefCell::default() }
    }

    pub fn update(&self, by: Property, subtasks: HashMap<TaskId, (usize, usize)>) {
        self.by.set(by);
        self.subtasks.replace(subtasks);
    }

    /// The same as [`Facts::has_details`] without collecting them, to know heights early.
    pub fn has_details(&self, task: &Task, cx: &Context) -> bool {
        self.by.get() != Property::Status
            || task.importance != Importance::Normal
            || task.sync != SyncState::Synced
            || task.schedule.due().is_some()
            || task.assignees.iter().any(|id| cx.catalog.contacts.contains_key(id))
            || task.comment_count > 0
            || self.subtasks.borrow().contains_key(&task.id)
            || task.parents.iter().any(|parent| self.data.task(*parent).is_some())
    }

    pub fn facts(&self, id: TaskId) -> Option<Facts> {
        let task = self.data.task(id)?;
        let catalog = self.data.catalog();
        let now = self.data.clock().now();
        let today = now.date();
        let cx = Context {
            catalog: &catalog,
            today,
            zone: now.time_zone(),
            first_weekday: ui_kit::first_weekday(),
        };
        let mut people: Vec<_> =
            task.assignees.iter().filter_map(|id| catalog.contacts.get(id)).cloned().collect();
        let more_people = people.len().saturating_sub(Avatars::MAX);
        people.truncate(Avatars::MAX);
        let overdue = When::of(&task, &cx) == Some(When::Overdue);
        let due = task.schedule.due();
        let status = (self.by.get() != Property::Status).then(|| {
            let status = catalog.statuses.get(&task.status);
            status.map_or(("Unknown status".to_owned(), Color::NEUTRAL), |status| {
                (status.name.clone(), status.color)
            })
        });
        Some(Facts {
            id,
            people,
            more_people,
            due: due.map(|due| Due { text: format::near_date(due, today), overdue }),
            importance: task.importance,
            status,
            parent: task.parents.iter().find_map(|id| self.data.task(*id)).map(|task| task.title),
            subtasks: self.subtasks.borrow().get(&id).copied(),
            comments: task.comment_count as usize,
            sync: task.sync,
            title: task.title,
        })
    }
}
