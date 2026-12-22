//! Values as short text, for showing both sides of a conflict.

use model::fields_input::format_clock_time;
use model::{
    Catalog, ContactId, Edit, FieldValue, Importance, LinkKind, MINUTES_PER_DAY, Schedule,
};

use crate::plan::Op;

/// What the operation would set, such as "In Review" or "Jan 14, 2027 – Jan 28, 2027".
pub(crate) fn describe(catalog: &Catalog, op: &Op) -> String {
    match op {
        Op::Task(edit) => match edit {
            Edit::SetTitle(_, text) | Edit::SetDescription(_, text) => text.clone(),
            Edit::SetStatus(_, id) => catalog
                .statuses
                .get(id)
                .map_or_else(|| "Unknown status".to_owned(), |status| status.name.clone()),
            Edit::SetImportance(_, importance) => match importance {
                Importance::Low => "Low",
                Importance::Normal => "Normal",
                Importance::High => "High",
            }
            .to_owned(),
            Edit::SetSchedule(_, schedule) => dates(schedule),
            Edit::SetField(_, _, value) => {
                value.as_ref().map_or_else(|| "Empty".to_owned(), |value| field(catalog, value))
            }
            _ => String::new(),
        },
        Op::PutLink(link) => {
            let kind = match link.kind {
                LinkKind::FinishToStart => "Finish to start",
                LinkKind::StartToStart => "Start to start",
                LinkKind::FinishToFinish => "Finish to finish",
                LinkKind::StartToFinish => "Start to finish",
            };
            format!("{kind}, {} days", link.lag / MINUTES_PER_DAY)
        }
        Op::PutComment { comment, .. } => comment.markup.clone(),
        Op::RenameFolder(_, title) => title.clone(),
        Op::DropLink(_) | Op::DropComment { .. } => "Removed".to_owned(),
        _ => String::new(),
    }
}

fn dates(schedule: &Schedule) -> String {
    match schedule.span() {
        None => "No dates".to_owned(),
        Some((_, due)) if schedule.is_milestone() => due.strftime("%b %-d, %Y").to_string(),
        Some((start, due)) => {
            format!("{} – {}", start.strftime("%b %-d, %Y"), due.strftime("%b %-d, %Y"))
        }
    }
}

fn field(catalog: &Catalog, value: &FieldValue) -> String {
    let name = |id: &ContactId| {
        catalog.contacts.get(id).map_or_else(|| "Unknown".to_owned(), |who| who.name.clone())
    };
    match value {
        FieldValue::Text(text)
        | FieldValue::Number(text)
        | FieldValue::Choice(text)
        | FieldValue::Raw(text) => text.clone(),
        FieldValue::Date(date) => date.strftime("%b %-d, %Y").to_string(),
        FieldValue::Duration(minutes) => format_clock_time(*minutes),
        FieldValue::Checkbox(on) => if *on { "Yes" } else { "No" }.to_owned(),
        FieldValue::Choices(all) => all.join(", "),
        FieldValue::Contacts(all) => all.iter().map(name).collect::<Vec<_>>().join(", "),
    }
}
