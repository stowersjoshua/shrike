use jiff::Timestamp;

use super::{CustomFieldValue, Metadata, WeekDay};
use crate::Id;

record! {
    /// The one account a token can see.
    pub struct Account {
        id: Id,
    } optional {
        name: String,
        /// `dd/MM/yyyy` or `MM/dd/yyyy`.
        date_format: String,
        first_day_of_week: WeekDay,
        work_days: Vec<WeekDay>,
        /// The virtual folder above all spaces. Also the place for a task that is only a subtask.
        root_folder_id: Id,
        /// A virtual folder that can be queried but not written to.
        recycle_bin_id: Id,
        created_date: Timestamp,
        joined_date: Timestamp,
        subscription: Subscription,
        metadata: Vec<Metadata>,
        custom_fields: Vec<CustomFieldValue>,
    }
}

record! {
    pub struct Subscription {
    } optional {
        #[serde(rename = "type")]
        kind: String,
        paid: bool,
        suspended: bool,
        #[serde(deserialize_with = "super::number::whole")]
        user_limit: i64,
    }
}

record! {
    /// A named colour. Statuses and field options refer to colours by name.
    pub struct Color {
        name: String,
    } optional {
        /// `#RRGGBB`.
        hex: String,
    }
}

record! {
    /// The current id for a number from an old link.
    pub struct ConvertedId {
        id: Id,
    } optional {
        api_v2_id: String,
    }
}
