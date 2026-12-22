//! What views ask for, and how they filter, sort and group it.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    AttachmentId, CommentId, ContactId, FieldId, FolderId, Link, StatusGroup, StatusId, Task,
    TaskId,
};

/// A set of tasks a view can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Scope {
    /// Everything in a space, folder or project, including subfolders and subtasks.
    Folder(FolderId),
    /// Active tasks assigned to the signed-in user.
    MyWork,
}

/// All tasks of a scope with the links between them. Unsorted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskSet {
    /// Increases with every change to the local data.
    pub generation: u64,
    pub tasks: Vec<Task>,
    /// Links with at least one end in `tasks`.
    pub links: Vec<Link>,
}

/// The current state of some tasks of a scope, to patch a [`TaskSet`] a view already holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskPatch {
    pub generation: u64,
    /// Tasks that are in the scope now.
    pub present: Vec<Task>,
    /// Tasks that are not, or no longer, in the scope.
    pub absent: Vec<TaskId>,
    /// Replaces all links that touch the requested tasks.
    pub links: Vec<Link>,
}

impl TaskSet {
    /// Brings the set up to date. Ask for one patch at a time, or an older answer that arrives
    /// late can bring back an older state of a task.
    pub fn apply(&mut self, patch: TaskPatch) {
        let absent: HashSet<TaskId> = patch.absent.into_iter().collect();
        let mut present: HashMap<TaskId, Task> =
            patch.present.into_iter().map(|task| (task.id, task)).collect();

        self.links.retain(|link| {
            [link.predecessor, link.successor]
                .iter()
                .all(|end| !absent.contains(end) && !present.contains_key(end))
        });
        self.links.extend(patch.links);

        self.tasks.retain(|task| !absent.contains(&task.id));
        for task in &mut self.tasks {
            if let Some(new) = present.remove(&task.id) {
                *task = new;
            }
        }
        let mut added: Vec<Task> = present.into_values().collect();
        added.sort_by_key(|task| task.id);
        self.tasks.extend(added);
        self.generation = self.generation.max(patch.generation);
    }
}

/// A property of a task that can be a column, a sort key, a group or a filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Property {
    Title,
    Status,
    Assignees,
    Start,
    Due,
    Duration,
    Importance,
    Folders,
    Author,
    Created,
    Updated,
    Completed,
    Field(FieldId),
}

/// Conditions that must all hold. No conditions means everything matches.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    /// Every word must occur in the title. Case and accents do not matter.
    pub text: String,
    pub conditions: Vec<Condition>,
}

impl Filter {
    /// Whether it can leave anything out.
    pub fn is_active(&self) -> bool {
        !self.conditions.is_empty() || !self.text.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    pub negate: bool,
    pub test: Test,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Test {
    /// Any of these.
    StatusIn(Vec<StatusId>),
    StatusGroupIn(Vec<StatusGroup>),
    /// Any of these people. An empty list means "nobody assigned".
    AssignedTo(Vec<ContactId>),
    /// Start, due, created, updated, completed or a date field lies in the range, ends included.
    DateWithin {
        property: Property,
        range: DateRange,
    },
    ImportanceIn(Vec<crate::Importance>),
    /// The text form of a custom field contains this, ignoring case.
    FieldContains(FieldId, String),
    FieldIsAnyOf(FieldId, Vec<String>),
    /// The number, percentage, amount of money or duration in a custom field compares like this.
    /// Never holds without such a value. Durations count in minutes.
    FieldCompares(FieldId, Comparison),
    /// The property has no value.
    Empty(Property),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Comparison {
    Equal(f64),
    LessThan(f64),
    AtMost(f64),
    MoreThan(f64),
    AtLeast(f64),
    /// Both ends included, whichever comes first.
    Between(f64, f64),
}

impl Comparison {
    pub fn holds(self, value: f64) -> bool {
        match self {
            Self::Equal(wanted) => value == wanted,
            Self::LessThan(limit) => value < limit,
            Self::AtMost(limit) => value <= limit,
            Self::MoreThan(limit) => value > limit,
            Self::AtLeast(limit) => value >= limit,
            Self::Between(one, other) => (one.min(other)..=one.max(other)).contains(&value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateRange {
    Between(Option<Date>, Option<Date>),
    /// Before today, and the task is still active.
    Overdue,
    Today,
    /// The calendar week around today, from the first weekday of the user's region.
    ThisWeek,
    NextWeek,
    ThisMonth,
    /// From today, this many days ahead.
    NextDays(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sort {
    /// The shared manual order.
    Manual,
    By {
        property: Property,
        descending: bool,
    },
}

/// A saved arrangement of a view. Stored locally; Wrike has no API for saved views.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewSettings {
    pub filter: Filter,
    pub sort: Sort,
    pub group: Option<Property>,
    /// Visible columns in order, with their width in pixels.
    pub columns: Vec<(Property, u16)>,
    /// If false, completed and canceled tasks are hidden.
    pub show_completed: bool,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            filter: Filter::default(),
            sort: Sort::Manual,
            group: None,
            columns: vec![
                (Property::Title, 380),
                (Property::Status, 130),
                (Property::Assignees, 150),
                (Property::Start, 90),
                (Property::Due, 90),
                (Property::Importance, 100),
            ],
            show_completed: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub limit: usize,
    /// Also search descriptions and comments, not only titles.
    pub full_text: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub target: SearchTarget,
    pub title: String,
    /// Where it is, such as "Field Robotics / Harbor Drone".
    pub location: String,
    /// Matching text from a description or comment.
    pub excerpt: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SearchTarget {
    Task(TaskId),
    Folder(FolderId),
    Comment(TaskId, CommentId),
    Attachment(TaskId, AttachmentId),
}
