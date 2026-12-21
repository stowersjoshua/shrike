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
