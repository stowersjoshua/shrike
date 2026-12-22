//! Values as short text, for showing two of them side by side.

use jiff::civil::Date;
use model::{Catalog, FieldValue, Importance, LinkKind, MINUTES_PER_DAY, Schedule, TaskId};

use crate::intent::{Slot, Value};
use crate::text::plain;

pub(crate) fn value(
    slot: Slot,
    value: &Value,
    catalog: &Catalog,
    title: impl Fn(TaskId) -> Option<String>,
) -> String {
    let contact = |id| match catalog.contacts.get(id) {
        Some(contact) => contact.name.clone(),
        None => "Unknown person".to_owned(),
    };
    match value {
        Value::Exists(true) => "Exists".to_owned(),
        Value::Exists(false) => "Deleted".to_owned(),
        Value::Text(text) if slot == Slot::Description => or_empty(plain(text)),
        Value::Text(text) => or_empty(text.clone()),
        Value::Status(id) => match catalog.statuses.get(id) {
            Some(status) => status.name.clone(),
            None => "Unknown status".to_owned(),
        },
        Value::Importance(Importance::High) => "High".to_owned(),
        Value::Importance(Importance::Normal) => "Normal".to_owned(),
        Value::Importance(Importance::Low) => "Low".to_owned(),
        Value::Schedule(schedule) => show_schedule(schedule),
        Value::Field(None) => or_empty(String::new()),
        Value::Field(Some(value)) => match value {
            FieldValue::Text(text)
            | FieldValue::Number(text)
            | FieldValue::Choice(text)
            | FieldValue::Raw(text) => or_empty(text.clone()),
            FieldValue::Date(date) => show_date(*date),
            FieldValue::Duration(minutes) => format!("{}:{:02}", minutes / 60, minutes % 60),
            FieldValue::Checkbox(true) => "Yes".to_owned(),
            FieldValue::Checkbox(false) => "No".to_owned(),
            FieldValue::Choices(choices) => choices.join(", "),
            FieldValue::Contacts(people) => {
                people.iter().map(contact).collect::<Vec<_>>().join(", ")
            }
        },
        Value::Member(is_member) => {
            let who = match slot {
                Slot::Assignee(id) => contact(&id),
                Slot::Folder(id) => {
                    catalog.folders.get(&id).map(|f| f.title.clone()).unwrap_or_default()
                }
                Slot::Parent(id) => title(id).unwrap_or_default(),
                _ => String::new(),
            };
            match (slot, is_member) {
                (Slot::Assignee(_), true) => format!("Assigned to {who}"),
                (Slot::Assignee(_), false) => format!("Not assigned to {who}"),
                (Slot::Parent(_), true) => format!("Subtask of “{who}”"),
                (Slot::Parent(_), false) => format!("Not a subtask of “{who}”"),
                (_, true) => format!("In “{who}”"),
                (_, false) => format!("Not in “{who}”"),
            }
        }
        Value::Place { .. } => "Another place in the list".to_owned(),
        Value::Link(None) => "No link".to_owned(),
        Value::Link(Some((kind, lag))) => show_link(*kind, *lag),
        Value::Comment(None) => "Deleted".to_owned(),
        Value::Comment(Some(markup)) => or_empty(plain(markup)),
    }
}

/// A value of a task with several, so with the name of what it is.
pub(crate) fn change(
    slot: Slot,
    new: &Value,
    catalog: &Catalog,
    title: impl Fn(TaskId) -> Option<String>,
) -> String {
    let name = match slot {
        Slot::Title => "Title",
        Slot::Status => "Status",
        Slot::Importance => "Importance",
        Slot::Schedule => "Dates",
        Slot::Description => return "New description".to_owned(),
        Slot::Field(id) => catalog.fields.get(&id).map_or("Field", |field| &field.title),
        _ => return value(slot, new, catalog, title),
    };
    format!("{name}: {}", value(slot, new, catalog, title))
}

fn or_empty(text: String) -> String {
    if text.trim().is_empty() { "Empty".to_owned() } else { text }
}

fn show_date(date: Date) -> String {
    date.strftime("%b %-d, %Y").to_string()
}

fn show_schedule(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Backlog { .. } => "Not scheduled".to_owned(),
        Schedule::Milestone { due } => format!("Milestone on {}", show_date(due.date())),
        Schedule::Planned { start, due, .. } if start.date() == due.date() => show_date(due.date()),
        Schedule::Planned { start, due, .. } => {
            format!("{} – {}", show_date(start.date()), show_date(due.date()))
        }
    }
}

fn show_link(kind: LinkKind, lag: i64) -> String {
    let kind = match kind {
        LinkKind::FinishToStart => "Finish to start",
        LinkKind::StartToStart => "Start to start",
        LinkKind::FinishToFinish => "Finish to finish",
        LinkKind::StartToFinish => "Start to finish",
    };
    let size = lag.abs();
    let amount = match (size / MINUTES_PER_DAY, size % MINUTES_PER_DAY) {
        (_, 0) if size == 0 => return kind.to_owned(),
        (1, 0) => "1 day".to_owned(),
        (days, 0) => format!("{days} days"),
        _ => format!("{size} min"),
    };
    format!("{kind}, {amount} {}", if lag > 0 { "later" } else { "earlier" })
}
