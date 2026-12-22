use jiff::Timestamp;
use jiff::civil::Date;

use super::{BillingType, CustomFieldValue, Finance, Metadata};
use crate::Id;

open_enum! {
    /// Where an item lives. The `Rb` values mean that it is in the recycle bin.
    pub enum ItemScope {
        WsRoot = "WsRoot",
        RbRoot = "RbRoot",
        WsFolder = "WsFolder",
        RbFolder = "RbFolder",
        WsTask = "WsTask",
        RbTask = "RbTask",
    }
}

impl ItemScope {
    pub fn is_deleted(&self) -> bool {
        matches!(self, Self::RbRoot | Self::RbFolder | Self::RbTask)
    }
}

record! {
    /// A folder, project or space. A project is a folder with `project`.
    pub struct Folder {
        id: Id,
    } optional {
        account_id: Id,
        title: String,
        color: String,
        created_date: Timestamp,
        updated_date: Timestamp,
        /// HTML.
        description: String,
        brief_description: String,
        shared_ids: Vec<Id>,
        parent_ids: Vec<Id>,
        /// Can name folders the user cannot see, and following it can lead in circles.
        child_ids: Vec<Id>,
        super_parent_ids: Vec<Id>,
        scope: ItemScope,
        has_attachments: bool,
        #[serde(deserialize_with = "super::number::whole")]
        attachment_count: i64,
        permalink: String,
        workflow_id: Id,
        metadata: Vec<Metadata>,
        custom_fields: Vec<CustomFieldValue>,
        /// Custom fields shown as columns.
        custom_column_ids: Vec<Id>,
        custom_item_type_id: Id,
        project: Project,
        /// Whether this folder is a space.
        space: bool,
    }
}

record! {
    /// The short form used in the folder tree.
    pub struct FolderNode {
        id: Id,
    } optional {
        title: String,
        color: String,
        child_ids: Vec<Id>,
        scope: ItemScope,
        project: Project,
        space: bool,
    }
}

open_enum! {
    pub enum ProjectStatus {
        Green = "Green",
        Yellow = "Yellow",
        Red = "Red",
        Completed = "Completed",
        OnHold = "OnHold",
        Cancelled = "Cancelled",
        /// See `custom_status_id`.
        Custom = "Custom",
    }
}

record! {
    pub struct Project {
    } optional {
        author_id: Id,
        owner_ids: Vec<Id>,
        status: ProjectStatus,
        /// Can be an empty id when `status` is not `Custom`.
        custom_status_id: Id,
        start_date: Date,
        end_date: Date,
        created_date: Timestamp,
        completed_date: Timestamp,
        contract_type: BillingType,
        finance: Finance,
    }
}

open_enum! {
    pub enum SpaceAccess {
        Locked = "Locked",
        Personal = "Personal",
        Private = "Private",
        Public = "Public",
    }
}

record! {
    /// A space. Its id also works as a folder id.
    pub struct Space {
        id: Id,
    } optional {
        title: String,
        avatar_url: String,
        access_type: SpaceAccess,
        archived: bool,
        description: String,
        guest_role_id: Id,
        default_project_workflow_id: Id,
        default_task_workflow_id: Id,
        suggested_project_workflow_ids: Vec<Id>,
        suggested_task_workflow_ids: Vec<Id>,
        members: Vec<SpaceMember>,
        work_schedule_id: Id,
    }
}

record! {
    pub struct SpaceMember {
        id: Id,
    } optional {
        access_role_id: Id,
        is_manager: bool,
    }
}

open_enum! {
    pub enum BlueprintScope {
        BpRoot = "BpRoot",
        FolderBp = "FolderBp",
        TaskBp = "TaskBp",
    }
}

record! {
    /// A template for a folder, project or task.
    pub struct Blueprint {
        id: Id,
    } optional {
        title: String,
        child_ids: Vec<Id>,
        scope: BlueprintScope,
        permalink: String,
        custom_fields: Vec<CustomFieldValue>,
    }
}
