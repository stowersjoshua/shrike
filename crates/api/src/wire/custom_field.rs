use jiff::Timestamp;

use crate::Id;

record! {
    /// The value of one custom field on a task, folder or contact.
    pub struct CustomFieldValue {
        /// The field's id. Two fields can have the same title.
        id: Id,
    } optional {
        /// Always text, whatever the field's type:
        ///
        /// | Type | Text |
        /// |---|---|
        /// | `Text` | HTML subset, or plain text if requested |
        /// | `Numeric` | `1250.5`; an empty string means unset |
        /// | `Date` | `2026-03-02` |
        /// | `Duration` | `HH:MM`, hours can exceed 99 |
        /// | `DropDown` | the option's text, which can be missing from the options |
        /// | `Multiple` | a JSON list **inside the string**, see [`Self::choices`] |
        /// | `Contacts` | ids separated by commas, see [`Self::contacts`] |
        ///
        /// Keep this text next to anything parsed from it: not all formats are documented.
        value: String,
    }
}

impl CustomFieldValue {
    /// The selected options of a `Multiple` field. `None` if the text is not a list of texts.
    pub fn choices(&self) -> Option<Vec<String>> {
        match self.value.as_deref() {
            None | Some("") => Some(Vec::new()),
            Some(text) => serde_json::from_str(text).ok(),
        }
    }

    /// The people in a `Contacts` field.
    pub fn contacts(&self) -> Vec<Id> {
        let text = self.value.as_deref().unwrap_or_default();
        text.split(',').map(str::trim).filter(|id| !id.is_empty()).map(Id::from).collect()
    }
}

open_enum! {
    pub enum CustomFieldType {
        Text = "Text",
        DropDown = "DropDown",
        /// Multiple selection.
        Multiple = "Multiple",
        Numeric = "Numeric",
        Currency = "Currency",
        Percentage = "Percentage",
        Date = "Date",
        Duration = "Duration",
        Checkbox = "Checkbox",
        Contacts = "Contacts",
        /// Read-only.
        CalculatedNumeric = "CalculatedNumeric",
        /// Read-only.
        CalculatedDate = "CalculatedDate",
        LinkToDatabase = "LinkToDatabase",
    }
}

open_enum! {
    pub enum InheritanceType {
        All = "All",
        Tasks = "Tasks",
        Projects = "Projects",
        Folders = "Folders",
    }
}

open_enum! {
    pub enum Aggregation {
        None = "None",
        Sum = "Sum",
        Average = "Average",
    }
}

open_enum! {
    pub enum EntityType {
        User = "User",
        WorkItem = "WorkItem",
    }
}

open_enum! {
    pub enum SpaceAudience {
        Admin = "Admin",
        Member = "Member",
    }
}

record! {
    /// The definition of a custom field.
    pub struct CustomField {
        id: Id,
    } optional {
        account_id: Id,
        title: String,
        #[serde(rename = "type")]
        kind: CustomFieldType,
        description: String,
        /// Set for fields that belong to one space.
        space_id: Id,
        added_to_spaces: Vec<Id>,
        archived: bool,
        archived_by: Id,
        archived_on: Timestamp,
        /// Obsolete, replaced by `sharing`.
        shared_ids: Vec<Id>,
        sharing: CustomFieldSharing,
        settings: CustomFieldSettings,
    }
}

record! {
    pub struct CustomFieldSharing {
    } optional {
        /// Absent means everyone; empty means only through membership in the space.
        reader_ids: Vec<Id>,
        /// Absent means everyone.
        writer_ids: Vec<Id>,
        space_readers: SpaceAudience,
        space_writers: SpaceAudience,
    }
}

record! {
    pub struct CustomFieldSettings {
    } optional {
        read_only: bool,
        inheritance_type: InheritanceType,
        applicable_entity_types: Vec<EntityType>,
        #[serde(deserialize_with = "super::number::whole")]
        decimal_places: i64,
        use_thousands_separator: bool,
        /// ISO code.
        currency: String,
        aggregation: Aggregation,
        /// Option texts without colours. `options` has the same with colours.
        values: Vec<String>,
        options: Vec<CustomFieldOption>,
        option_colors_enabled: bool,
        allow_other_values: bool,
        /// Who can be chosen in a `Contacts` field.
        contacts: Vec<Id>,
        allow_time: bool,
        timezone: String,
        link_to_database_info: DatabaseLink,
        mirror_info: MirrorInfo,
    }
}

record! {
    /// Options have no ids. A stored value is the option's text.
    pub struct CustomFieldOption {
        value: String,
    } optional {
        /// The name of a [`Color`](super::Color).
        color: String,
    }
}

record! {
    pub struct DatabaseLink {
    } optional {
        data_hub_database_id: Id,
        allow_multiple_entries: bool,
    }
}

record! {
    pub struct MirrorInfo {
    } optional {
        data_hub_field_id: Id,
        link_to_database_custom_field_id: Id,
    }
}
