use jiff::Timestamp;

use super::StatusGroup;
use crate::Id;

record! {
    pub struct Workflow {
        id: Id,
    } optional {
        name: String,
        description: String,
        standard: bool,
        hidden: bool,
        /// Probably in display order; Wrike does not say so.
        custom_statuses: Vec<CustomStatus>,
    }
}

record! {
    pub struct CustomStatus {
        id: Id,
    } optional {
        name: String,
        /// Whether `name` is a standard name that Wrike translates.
        standard_name: bool,
        /// The name of a [`Color`](super::Color).
        color: String,
        /// The default status of its group.
        standard: bool,
        group: StatusGroup,
        /// Still valid on existing tasks, but not to be offered.
        hidden: bool,
    }
}

open_enum! {
    pub enum RelatedType {
        Task = "Task",
        Project = "Project",
    }
}

record! {
    /// A kind of task or project defined by the account.
    pub struct CustomItemType {
        id: Id,
    } optional {
        title: String,
        description: String,
        related_type: RelatedType,
        icon: ItemTypeIcon,
        custom_field_ids: Vec<Id>,
        space_id: Id,
        added_to_spaces: Vec<Id>,
        is_deleted: bool,
        archived_by: Id,
        archived_on: Timestamp,
    }
}

record! {
    pub struct ItemTypeIcon {
    } optional {
        symbol: String,
    }
}
