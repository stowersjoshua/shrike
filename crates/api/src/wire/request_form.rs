use jiff::civil::Date;

use crate::Id;

record! {
    pub struct RequestForm {
        id: Id,
    } optional {
        title: String,
        /// Text with `<br>`.
        description: String,
        space_id: Id,
        pages: Vec<FormPage>,
    }
}

record! {
    pub struct FormPage {
        id: Id,
    } optional {
        title: String,
        fields: Vec<FormField>,
    }
}

open_enum! {
    pub enum FormFieldType {
        TextField = "TextField",
        TextArea = "TextArea",
        Number = "Number",
        Name = "Name",
        Email = "Email",
        Date = "Date",
        ComboBox = "ComboBox",
        CheckBox = "CheckBox",
        User = "User",
        Importance = "Importance",
        Attachment = "Attachment",
        Separator = "Separator",
    }
}

record! {
    pub struct FormField {
        id: Id,
    } optional {
        title: String,
        #[serde(rename = "type")]
        kind: FormFieldType,
        mandatory: bool,
        helper_text: String,
        prompt: String,
        #[serde(deserialize_with = "super::number::whole")]
        line_count: i64,
        date_format: String,
        items: Vec<FormItem>,
        limit: FormDateLimit,
    }
}

record! {
    /// One choice of a form field.
    pub struct FormItem {
        id: Id,
    } optional {
        title: String,
        selected_by_default: bool,
    }
}

open_enum! {
    pub enum FormDateLimitType {
        Unlimited = "UNLIMITED",
        FutureDateOnly = "FUTURE_DATE_ONLY",
        DateBefore = "DATE_BEFORE",
        DateAfter = "DATE_AFTER",
        DateBetween = "DATE_BETWEEN",
        DaysAfterToday = "X_DAYS_AFTER_TODAY",
    }
}

record! {
    /// Which dates a form field accepts.
    pub struct FormDateLimit {
    } optional {
        #[serde(rename = "type")]
        kind: FormDateLimitType,
        from: Date,
        to: Date,
        #[serde(deserialize_with = "super::number::whole")]
        days: i64,
    }
}
