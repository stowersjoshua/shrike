//! Local identifiers.
//!
//! These are integers assigned by the local store. They never change, so a view can hold on to one
//! even while a new item is still waiting to be created on the server. Wrike's own string ids stay
//! inside the store and the API crate.

use serde::{Deserialize, Serialize};

macro_rules! local_id {
    ($($(#[$doc:meta])* $name:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub i64);
    )*};
}

local_id! {
    /// A task, subtask or milestone.
    TaskId;
    /// A space, folder or project; Wrike treats all three as folders.
    FolderId;
    /// A user or a user group.
    ContactId;
    /// A custom status of some workflow.
    StatusId;
    WorkflowId;
    /// A custom field definition.
    FieldId;
    /// A dependency between two tasks.
    LinkId;
    CommentId;
    AttachmentId;
    ApprovalId;
    ItemTypeId;
    /// One accepted edit in the outbox.
    EditId;
}

impl FolderId {
    /// Stands for a folder that the same [`crate::EditBatch`] creates: the one of its `nth`
    /// [`crate::Edit::CreateFolder`], counted from 0. Only later edits of that batch may use it.
    /// The real id is in the receipt, and nothing but a batch ever holds this one.
    ///
    /// The other way would be to create the folder, wait for its id, and submit the rest with an
    /// undo for both. Then a crash or a refusal in between leaves half of an action behind, an
    /// empty folder that nobody asked for, and every backend has to join batches after the fact.
    /// So a batch stays what it is: one action that is accepted, shown and undone as a whole.
    pub fn in_batch(nth: usize) -> Self {
        // Stored ids are positive.
        Self(-1 - i64::try_from(nth).unwrap_or(i64::MAX))
    }

    /// The counterpart of [`in_batch`](Self::in_batch). `None` for the id of a real folder.
    pub(crate) fn nth_in_batch(self) -> Option<usize> {
        if self.0 < 0 { usize::try_from(-1 - self.0).ok() } else { None }
    }
}
