//! What a user can change.
//!
//! Edits describe intent ("add this assignee"), not new rows. The store applies them on top of
//! the server state at once, so views show the result immediately, and the sync engine sends them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    BackendError, CommentId, ContactId, EditId, FieldId, FieldValue, FolderId, Importance, LinkId,
    LinkKind, Schedule, StatusId, TaskId,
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

    CreateFolder(NewFolder),
    /// Also for a project, but not for a space.
    RenameFolder(FolderId, String),
    /// Moves the folder to Wrike's recycle bin. Refused as long as anything is in it, because
    /// Wrike would delete that as well. Not for a space.
    DeleteFolder(FolderId),
    /// Brings a deleted folder back to where it was, with its old id.
    RestoreFolder(FolderId),
}

impl Edit {
    /// The task whose own row the edit changes. `None` for a new task, for links, which touch
    /// two tasks, and for edits that name only a comment or a folder.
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
            | Self::DeleteComment(_)
            | Self::CreateFolder(_)
            | Self::RenameFolder(..)
            | Self::DeleteFolder(_)
            | Self::RestoreFolder(_) => None,
        }
    }

    /// The folder that the edit itself changes. `None` for a new folder, and for edits that only
    /// put something into a folder or take it out.
    pub fn folder(&self) -> Option<FolderId> {
        match self {
            Self::RenameFolder(folder, _)
            | Self::DeleteFolder(folder)
            | Self::RestoreFolder(folder) => Some(*folder),
            _ => None,
        }
    }

    /// The one folder that the edit names in any way, to put another in its place.
    pub fn named_folder_mut(&mut self) -> Option<&mut FolderId> {
        match self {
            Self::CreateTask(new) => new.folder.as_mut(),
            Self::AddFolder(_, folder)
            | Self::RemoveFolder(_, folder)
            | Self::CreateFolder(NewFolder { parent: folder, .. })
            | Self::RenameFolder(folder, _)
            | Self::DeleteFolder(folder)
            | Self::RestoreFolder(folder) => Some(folder),
            Self::DeleteTask(_)
            | Self::RestoreTask(_)
            | Self::SetTitle(..)
            | Self::SetStatus(..)
            | Self::SetImportance(..)
            | Self::SetSchedule(..)
            | Self::SetField(..)
            | Self::SetDescription(..)
            | Self::AddAssignee(..)
            | Self::RemoveAssignee(..)
            | Self::AddParent(..)
            | Self::RemoveParent(..)
            | Self::MoveNextTo { .. }
            | Self::AddLink { .. }
            | Self::ChangeLink { .. }
            | Self::RemoveLink(_)
            | Self::AddComment { .. }
            | Self::ChangeComment { .. }
            | Self::DeleteComment(_)
            | Self::AddAttachment { .. } => None,
        }
    }

    /// Replaces [`FolderId::in_batch`] by the real id. `made` are the folders that the edits
    /// before this one have created, in order. A backend does this with every edit of a batch
    /// before anything else, so that no stand-in is ever stored.
    ///
    /// [`BackendError::NotFound`] if the batch has not created that folder by then.
    pub fn fill_in_folder(&mut self, made: &[FolderId]) -> Result<(), BackendError> {
        if let Some(folder) = self.named_folder_mut()
            && let Some(nth) = folder.nth_in_batch()
        {
            *folder = made.get(nth).copied().ok_or(BackendError::NotFound)?;
        }
        Ok(())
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

/// A folder to create. It gets the workflow of its parent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewFolder {
    /// Spaces around it are dropped.
    pub title: String,
    /// A space, folder or project.
    pub parent: FolderId,
}

/// Edits made by one user action. They are shown, undone and reported together.
///
/// Each edit builds on the ones before it. For a folder that the batch itself creates there is
/// [`FolderId::in_batch`], so moving a task into a new folder is one batch:
///
/// ```
/// # use model::{Edit, EditBatch, FolderId, NewFolder, TaskId};
/// # let (open, task) = (FolderId(1), TaskId(1));
/// let new = FolderId::in_batch(0);
/// let edits = vec![
///     Edit::CreateFolder(NewFolder { title: "Sea trials".to_owned(), parent: open }),
///     Edit::AddFolder(task, new),
///     Edit::RemoveFolder(task, open),
/// ];
/// let batch = EditBatch { label: "Move to New Folder".to_owned(), edits };
/// ```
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
    /// The same for the folders it created.
    pub folders: Vec<FolderId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UndoToken(pub i64);

/// An edit that could not be applied and waits for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct AttentionItem {
    pub id: EditId,
    /// `None` if the edit is about a folder.
    pub task: Option<TaskId>,
    /// The title of the task, or of the folder if the edit is about one.
    pub task_title: String,
    pub edit: Edit,
    pub problem: Problem,
}

impl AttentionItem {
    /// Whether the edit is about a folder and not about a task. [`Edit::folder`] tells which one,
    /// unless it is new.
    pub fn is_about_folder(&self) -> bool {
        matches!(self.edit, Edit::CreateFolder(_)) || self.edit.folder().is_some()
    }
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
    /// The folder that the edit changes, or puts something into, was deleted in Wrike. It is no
    /// longer in the catalog, so this is the title it had.
    FolderGone { title: String },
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
