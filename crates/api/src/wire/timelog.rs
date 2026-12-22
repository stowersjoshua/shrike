use jiff::Timestamp;
use jiff::civil::Date;

use super::{BillingType, Finance};
use crate::Id;

open_enum! {
    pub enum TimelogApprovalStatus {
        NotSubmitted = "NotSubmitted",
        Pending = "Pending",
        Approved = "Approved",
        Rejected = "Rejected",
    }
}

open_enum! {
    pub enum LockStatus {
        Locked = "Locked",
        Unlocked = "Unlocked",
    }
}

open_enum! {
    pub enum ExportStatus {
        NotExported = "NotExported",
        ReadyForExport = "ReadyForExport",
        Exported = "Exported",
    }
}

record! {
    /// Time spent on a task.
    pub struct Timelog {
        id: Id,
    } optional {
        task_id: Id,
        user_id: Id,
        category_id: Id,
        /// 0 to 24.
        hours: f64,
        tracked_date: Date,
        comment: String,
        created_date: Timestamp,
        updated_date: Timestamp,
        billing_type: BillingType,
        approval_status: TimelogApprovalStatus,
        /// A locked entry cannot be changed.
        lock_status: LockStatus,
        export_status: ExportStatus,
        finance: Finance,
    }
}

record! {
    pub struct TimelogCategory {
        id: Id,
    } optional {
        name: String,
        #[serde(deserialize_with = "super::number::whole")]
        order: i64,
        hidden: bool,
    }
}
