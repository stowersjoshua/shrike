use jiff::Timestamp;
use jiff::civil::{Date, DateTime};

use super::{BillingType, CustomFieldValue, Finance, ItemScope, Metadata};
use crate::Id;

open_enum! {
    /// The group a custom status belongs to.
    pub enum StatusGroup {
        Active = "Active",
        Completed = "Completed",
        Deferred = "Deferred",
        Cancelled = "Cancelled",
    }
}

open_enum! {
    pub enum Importance {
        High = "High",
        Normal = "Normal",
        Low = "Low",
    }
}

open_enum! {
    pub enum DatesType {
        /// Not scheduled.
        Backlog = "Backlog",
        /// Only a due date.
        Milestone = "Milestone",
        /// A start and a due date.
        Planned = "Planned",
    }
}

record! {
    /// A task, subtask or milestone.
    ///
    /// Lists always return the fields up to `priority`; the rest must be asked for. Reading by id
    /// returns most of them, and takes a different list of extra fields.
    pub struct Task {
        id: Id,
    } optional {
        account_id: Id,
        title: String,
        status: StatusGroup,
        custom_status_id: Id,
        importance: Importance,
        created_date: Timestamp,
        /// Whole seconds, so two edits can share one value.
        updated_date: Timestamp,
        completed_date: Timestamp,
        dates: TaskDates,
        scope: ItemScope,
        permalink: String,
        /// Manual order. Sort **descending** and compare as plain text. Never invent one.
        priority: String,

        /// HTML.
        description: String,
        brief_description: String,
        /// Folders that hold the task directly.
        parent_ids: Vec<Id>,
        /// Folders inherited from the parent task.
        super_parent_ids: Vec<Id>,
        /// Parent tasks; there can be several.
        super_task_ids: Vec<Id>,
        sub_task_ids: Vec<Id>,
        shared_ids: Vec<Id>,
        author_ids: Vec<Id>,
        responsible_ids: Vec<Id>,
        responsible_placeholder_ids: Vec<Id>,
        follower_ids: Vec<Id>,
        followed_by_me: bool,
        has_attachments: bool,
        #[serde(deserialize_with = "super::number::whole")]
        attachment_count: i64,
        recurrent: bool,
        dependency_ids: Vec<Id>,
        metadata: Vec<Metadata>,
        /// Fields without a value are left out.
        custom_fields: Vec<CustomFieldValue>,
        custom_item_type_id: Id,
        billing_type: BillingType,
        work_schedule_id: Id,
        effort_allocation: EffortAllocation,
        finance: Finance,
        cascading_field_settings: Vec<CascadingField>,
    }
}

record! {
    /// Wall-clock values without a zone. Do not convert them.
    pub struct TaskDates {
    } optional {
        #[serde(rename = "type")]
        kind: DatesType,
        /// Working minutes, 480 per day. Depends on schedules only the server knows.
        #[serde(deserialize_with = "super::number::whole")]
        duration: i64,
        start: DateTime,
        due: DateTime,
        work_on_weekends: bool,
    }
}

open_enum! {
    pub enum EffortMode {
        None = "None",
        Basic = "Basic",
        Flexible = "Flexible",
        FullTime = "FullTime",
    }
}

record! {
    /// Planned effort, in minutes.
    pub struct EffortAllocation {
    } optional {
        mode: EffortMode,
        #[serde(deserialize_with = "super::number::whole")]
        total_effort: i64,
        #[serde(deserialize_with = "super::number::whole")]
        allocated_effort: i64,
        daily_allocation_percentage: f64,
        responsible_allocation: Vec<ResponsibleAllocation>,
    }
}

record! {
    /// Belongs to a user or to a placeholder.
    pub struct ResponsibleAllocation {
    } optional {
        user_id: Id,
        placeholder_id: Id,
        daily_allocation: Vec<DailyAllocation>,
    }
}

record! {
    pub struct DailyAllocation {
    } optional {
        date: Date,
        #[serde(deserialize_with = "super::number::whole")]
        effort_minutes: i64,
    }
}

record! {
    pub struct CascadingField {
    } optional {
        /// The id of a custom field, or the name of a system field.
        field_id: String,
        system_field: bool,
        enabled_by: Id,
        enabled_at: String,
    }
}

open_enum! {
    /// The first word is the predecessor's end, the second the successor's.
    pub enum RelationType {
        FinishToStart = "FinishToStart",
        StartToStart = "StartToStart",
        FinishToFinish = "FinishToFinish",
        StartToFinish = "StartToFinish",
    }
}

record! {
    /// A link between two tasks or two projects: the successor waits for the predecessor.
    pub struct Dependency {
        id: Id,
    } optional {
        predecessor_id: Id,
        successor_id: Id,
        relation_type: RelationType,
        /// Working minutes. Negative means overlap.
        #[serde(deserialize_with = "super::number::whole")]
        lag_time: i64,
    }
}
