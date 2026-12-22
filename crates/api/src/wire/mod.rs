//! Entities as Wrike sends them.
//!
//! Every field except an id is an `Option`, because Wrike returns many of them only on request and
//! its lists and by-id reads return different sets. **`None` means "not told"**: never overwrite a
//! known value because a field is missing. Enums keep names they do not know in `Unknown`.
//!
//! All types can be serialized again, for the simulator and for keeping the server's answer.

mod account;
mod attachment;
mod comment;
mod contact;
mod custom_field;
mod folder;
mod job;
mod number;
mod oauth;
mod request_form;
mod task;
mod timelog;
mod work_schedule;
mod workflow;

use serde::{Deserialize, Serialize};

pub use account::*;
pub use attachment::*;
pub use comment::*;
pub use contact::*;
pub use custom_field::*;
pub use folder::*;
pub use job::*;
pub use oauth::*;
pub use request_form::*;
pub use task::*;
pub use timelog::*;
pub use work_schedule::*;
pub use workflow::*;

/// What wraps every successful JSON answer. `data` is a list even for a single item.
///
/// Do not reject an unexpected `kind`. The only one that matters is `folderTree`, which has
/// [`FolderNode`] items where `folders` has [`Folder`] items.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Envelope<T> {
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_page_token: Option<String>,
    /// Wrike does not explain this number. Do not rely on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_size: Option<u64>,
    pub data: Vec<T>,
}

/// The body of an error answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub error: crate::ErrorCode,
    #[serde(default)]
    pub error_description: String,
}

record! {
    /// A small note that only our own API application can see. The key has fewer than 50
    /// characters from `A-Z a-z 0-9 _ -`, the value fewer than 1000 characters.
    pub struct Metadata {
        key: String,
    } optional {
        value: String,
    }
}

open_enum! {
    pub enum BillingType {
        Billable = "Billable",
        NonBillable = "NonBillable",
    }
}

record! {
    /// Money totals. Folders also have `budget`, `planned_cost` and `planned_fees`; time entries
    /// have only the actual values.
    pub struct Finance {
    } optional {
        budget: f64,
        planned_cost: f64,
        actual_cost: f64,
        planned_fees: f64,
        actual_fees: f64,
        /// ISO code.
        currency: String,
    }
}

open_enum! {
    pub enum WeekDay {
        Monday = "Mon",
        Tuesday = "Tue",
        Wednesday = "Wed",
        Thursday = "Thu",
        Friday = "Fri",
        Saturday = "Sat",
        Sunday = "Sun",
    }
}
