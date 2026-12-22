//! Tasks and what hangs off them.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{
    ApprovalId, AttachmentId, CommentId, ContactId, FieldId, FolderId, ItemTypeId, Link, Schedule,
    StatusId, TaskId,
};

/// One task as views show it: server state with the user's unsent edits already applied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub status: StatusId,
    pub importance: Importance,
    pub schedule: Schedule,
    pub assignees: Vec<ContactId>,
    /// Folders, projects and spaces that hold the task directly. A task can be in several.
    /// Empty for a pure subtask, which is located through `parents`.
    pub folders: Vec<FolderId>,
    /// Parent tasks. A subtask can have several.
    pub parents: Vec<TaskId>,
    /// Manual order shared by everyone. Sort **descending**, comparing as plain text.
    pub rank: String,
    pub author: Option<ContactId>,
    pub created: Timestamp,
    pub updated: Timestamp,
    pub completed: Option<Timestamp>,
    /// Only fields that have a value.
    pub fields: BTreeMap<FieldId, FieldValue>,
    pub item_type: Option<ItemTypeId>,
    pub attachment_count: u32,
    /// Comments that are known here, unsent ones included, so without waiting for anything. Wrike
    /// does not tell the number. Until the comments of the task were loaded once, only recent
    /// ones may be known, and then this is a lower limit; see [`TaskDetail::complete`].
    pub comment_count: u32,
    pub recurring: bool,
    /// The item's page in Wrike. Absent until the server has created the task.
    pub permalink: Option<String>,
    pub sync: SyncState,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub enum Importance {
    Low,
    #[default]
    Normal,
    High,
}

/// Whether what the user sees is also what Wrike has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SyncState {
    #[default]
    Synced,
    /// Has edits that Wrike has not confirmed yet.
    Pending,
    /// An edit failed or conflicts, and the user has to decide.
    NeedsAttention,
}

/// The value of a custom field.
///
/// `Raw` keeps text that could not be parsed for its field type. It is shown as it is and never
/// written back, so an unknown format cannot destroy data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FieldValue {
    /// Plain text. Markup from text fields is already removed.
    Text(String),
    /// Plain decimal text, such as `1250.5`. Kept as text so nothing is lost to rounding.
    Number(String),
    Date(Date),
    /// Minutes of clock time.
    Duration(i64),
    Checkbox(bool),
    /// One option of a dropdown, by its text; Wrike's options have no ids.
    Choice(String),
    Choices(Vec<String>),
    Contacts(Vec<ContactId>),
    Raw(String),
}

/// Everything the detail pane shows beyond the [`Task`] itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskDetail {
    pub task: Task,
    /// In Wrike's HTML dialect. The `markup` crate turns it into something to display.
    pub description: String,
    pub subtasks: Vec<Task>,
    pub parents: Vec<Task>,
    /// Links to and from this task, each with the task at the other end.
    pub links: Vec<(Link, Task)>,
    pub followers: Vec<ContactId>,
    /// Oldest first.
    pub comments: Vec<Comment>,
    pub attachments: Vec<Attachment>,
    pub approvals: Vec<Approval>,
    /// False while comments, attachments or approvals have never been loaded for this task.
    pub complete: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: CommentId,
    pub author: Option<ContactId>,
    pub created: Timestamp,
    pub edited: bool,
    /// In Wrike's HTML dialect.
    pub markup: String,
    /// First comment of the thread this one replies to.
    pub reply_to: Option<CommentId>,
    pub sync: SyncState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: AttachmentId,
    pub name: String,
    pub content_type: Option<String>,
    pub size: Option<u64>,
    pub author: Option<ContactId>,
    pub created: Timestamp,
    pub version: u32,
    pub sync: SyncState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub id: ApprovalId,
    pub title: String,
    pub status: ApprovalStatus,
    pub due: Option<Date>,
    pub decisions: Vec<(ContactId, ApprovalStatus)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApprovalStatus {
    Draft,
    Pending,
    Approved,
    Rejected,
    Canceled,
}
