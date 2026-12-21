//! What views ask for, and how they filter, sort and group it.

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
    /// Case-insensitive; every word must occur in the title.
    pub text: String,
    pub conditions: Vec<Condition>,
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
    /// The property has no value.
    Empty(Property),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateRange {
    Between(Option<Date>, Option<Date>),
    Overdue,
    Today,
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
    pub show_completed: bool,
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
