//! What a user can change.
//!
//! Edits describe intent ("add this assignee"), not new rows. The store applies them on top of
//! the server state at once, so views show the result immediately, and the sync engine sends them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    CommentId, ContactId, EditId, FieldId, FieldValue, FolderId, Importance, LinkId, LinkKind,
    Schedule, StatusId, TaskId,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Edit {
    CreateTask(NewTask),
    /// Moves the task to Wrike's recycle bin.
    DeleteTask(TaskId),
    RestoreTask(TaskId),

    SetTitle(TaskId, String),
    SetStatus(TaskId, StatusId),
    SetImportance(TaskId, Importance),
    SetSchedule(TaskId, Schedule),
    /// `None` clears the field.
    SetField(TaskId, FieldId, Option<FieldValue>),
    /// In Wrike's HTML dialect.
    SetDescription(TaskId, String),

    AddAssignee(TaskId, ContactId),
    RemoveAssignee(TaskId, ContactId),
    AddFolder(TaskId, FolderId),
    RemoveFolder(TaskId, FolderId),
    /// Makes the first task a subtask of the second.
    AddParent(TaskId, TaskId),
    RemoveParent(TaskId, TaskId),
    /// Places `task` directly above or below `anchor` in the shared manual order.
    MoveNextTo {
        task: TaskId,
        anchor: TaskId,
        side: Side,
    },

    AddLink {
        predecessor: TaskId,
        successor: TaskId,
        kind: LinkKind,
        lag: i64,
    },
    ChangeLink {
        link: LinkId,
        kind: LinkKind,
        lag: i64,
    },
    RemoveLink(LinkId),

    AddComment {
        task: TaskId,
        markup: String,
        reply_to: Option<CommentId>,
    },
    ChangeComment {
        comment: CommentId,
        markup: String,
    },
    DeleteComment(CommentId),
    AddAttachment {
        task: TaskId,
        path: PathBuf,
    },
}

impl Edit {
    /// The task whose own row the edit changes. `None` for a new task, for links, which touch
    /// two tasks, and for edits that name only a comment.
    pub fn task(&self) -> Option<TaskId> {
        match self {
            Self::DeleteTask(task)
            | Self::RestoreTask(task)
            | Self::SetTitle(task, _)
            | Self::SetStatus(task, _)
            | Self::SetImportance(task, _)
            | Self::SetSchedule(task, _)
            | Self::SetField(task, _, _)
            | Self::SetDescription(task, _)
            | Self::AddAssignee(task, _)
            | Self::RemoveAssignee(task, _)
            | Self::AddFolder(task, _)
            | Self::RemoveFolder(task, _)
            | Self::AddParent(task, _)
            | Self::RemoveParent(task, _)
            | Self::MoveNextTo { task, .. }
            | Self::AddComment { task, .. }
            | Self::AddAttachment { task, .. } => Some(*task),
            Self::CreateTask(_)
            | Self::AddLink { .. }
            | Self::ChangeLink { .. }
            | Self::RemoveLink(_)
            | Self::ChangeComment { .. }
            | Self::DeleteComment(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Above,
    Below,
}

/// A task to create. Give a folder, a parent task, or both.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewTask {
    pub title: String,
    pub folder: Option<FolderId>,
    pub parent: Option<TaskId>,
    /// `None` lets the server pick the folder's default.
    pub status: Option<StatusId>,
    pub schedule: Schedule,
    pub assignees: Vec<ContactId>,
    pub importance: Importance,
    pub description: String,
    /// Directly above or below this task in the manual order. Without it, Wrike decides, which
    /// means the top. A task that is gone by then is no reason to refuse the new one, so the
    /// place is only a wish.
    #[serde(default)]
    pub place: Option<(TaskId, Side)>,
}

/// Edits made by one user action. They are shown, undone and reported together.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditBatch {
    /// For the undo entry and toasts, such as "Move 3 tasks". Written in the imperative.
    pub label: String,
    pub edits: Vec<Edit>,
}

impl EditBatch {
    pub fn one(label: impl Into<String>, edit: Edit) -> Self {
        Self { label: label.into(), edits: vec![edit] }
    }
}

/// Proof that a batch is stored on disk and visible in views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub undo: UndoToken,
    /// Ids of tasks created by the batch, in order. Usable at once, even offline.
    pub created: Vec<TaskId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UndoToken(pub i64);

/// An edit that could not be applied and waits for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct AttentionItem {
    pub id: EditId,
    pub task: Option<TaskId>,
    pub task_title: String,
    pub edit: Edit,
    pub problem: Problem,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// Wrike has a different value than the one the user saw when editing.
    /// Both are ready to display.
    Conflict { mine: String, theirs: String },
    /// Wrike refused the edit. The message explains why, in the user's terms.
    Rejected { message: String },
    /// The task was deleted in Wrike.
    TaskGone,
    /// A comment may or may not have been sent; sending again could notify people twice.
    MaybeSent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Apply my edit on top of the current state, or send it again.
    UseMine,
    /// Drop my edit and keep what Wrike has.
    Discard,
}
