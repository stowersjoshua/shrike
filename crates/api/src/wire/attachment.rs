use jiff::Timestamp;
use jiff::civil::Date;

use crate::Id;

open_enum! {
    pub enum AttachmentType {
        /// Stored by Wrike. The others are links to other services.
        Wrike = "Wrike",
        Google = "Google",
        DropBox = "DropBox",
        Box = "Box",
        OneDrive = "OneDrive",
        SharePoint = "SharePoint",
        External = "External",
        Dam = "DAM",
        Whiteboard = "Whiteboard",
    }
}

record! {
    /// One version of an attached file. Each version has its own id.
    pub struct Attachment {
        id: Id,
    } optional {
        author_id: Id,
        name: String,
        created_date: Timestamp,
        #[serde(deserialize_with = "super::number::whole")]
        version: i64,
        #[serde(rename = "type")]
        kind: AttachmentType,
        content_type: String,
        /// Bytes, or -1 for files stored elsewhere.
        #[serde(deserialize_with = "super::number::whole")]
        size: i64,
        task_id: Id,
        folder_id: Id,
        comment_id: Id,
        /// On an old version: the id of the newest one.
        current_attachment_id: Id,
        /// The first version, which approvals refer to.
        origin_version_id: Id,
        /// Public and valid for 24 hours, like `url`. Never store them.
        preview_url: String,
        url: String,
        playlist_url: String,
        review_ids: Vec<Id>,
        #[serde(deserialize_with = "super::number::whole")]
        width: i64,
        #[serde(deserialize_with = "super::number::whole")]
        height: i64,
        whiteboard_id: String,
    }
}

record! {
    /// Public links that are valid for 24 hours. Open them without our token.
    pub struct AttachmentUrl {
        url: String,
    } optional {
        playlist_url: String,
    }
}

open_enum! {
    pub enum ApprovalType {
        Regular = "Regular",
        FilesOnly = "FilesOnly",
    }
}

open_enum! {
    pub enum ApprovalStatus {
        Draft = "Draft",
        Pending = "Pending",
        Approved = "Approved",
        Rejected = "Rejected",
        Cancelled = "Cancelled",
        NotRequired = "NotRequired",
    }
}

open_enum! {
    pub enum DecisionStrategy {
        FirstDecisionWins = "FirstDecisionWins",
        WaitAllWithVeto = "WaitAllWithVeto",
    }
}

record! {
    /// A review of a task or folder. The API can read, create and cancel one, but not decide it.
    pub struct Approval {
        id: Id,
    } optional {
        task_id: Id,
        folder_id: Id,
        author_id: Id,
        title: String,
        description: String,
        #[serde(rename = "type")]
        kind: ApprovalType,
        status: ApprovalStatus,
        due_date: Date,
        updated_date: Timestamp,
        decisions: Vec<ApprovalDecision>,
        /// Ids of the first versions, see [`Attachment::origin_version_id`].
        attachment_ids: Vec<Id>,
        finished: bool,
        finisher_id: Id,
        auto_finish_on_approve: bool,
        auto_finish_on_reject: bool,
        final_decision_strategy: DecisionStrategy,
        task_group_status_change: TaskGroupStatusChange,
    }
}

record! {
    pub struct ApprovalDecision {
    } optional {
        approver_id: Id,
        status: ApprovalStatus,
        comment: String,
        updated_date: Timestamp,
    }
}

record! {
    pub struct TaskGroupStatusChange {
    } optional {
        task_id: Id,
        approval_status: String,
        task_stage_after_approval: String,
    }
}
