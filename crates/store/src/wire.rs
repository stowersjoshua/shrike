//! From Wrike's answers to values of the model.
//!
//! The store keeps an answer as it came, merged over what earlier answers told, and converts it
//! when rows are computed. A later version can therefore show more without fetching again.

use api::{Id, wire};
use model::{
    ApprovalStatus, Color, Contact, ContactId, Field, FieldId, FieldKind, FieldOption, Importance,
    LinkKind, Schedule, StatusGroup,
};
use serde::Serialize;
use serde_json::{Map, Value as Json};

use crate::error::Result;

/// The metadata key under which a created task carries [`crate::Intent::mark`].
pub const MARK_KEY: &str = "wrike-client-mark";

type Object = Map<String, Json>;

/// Puts a new answer over an older one. What the new one does not tell stays as it was.
fn merge(old: Option<&str>, new: &impl Serialize, drop: &[&str]) -> Result<Object> {
    let mut merged: Object = match old {
        Some(old) => serde_json::from_str(old)?,
        None => Object::new(),
    };
    if let Json::Object(new) = serde_json::to_value(new)? {
        merged.extend(new);
    }
    for key in drop {
        merged.remove(*key);
    }
    Ok(merged)
}

fn text(object: Object) -> String {
    Json::Object(object).to_string()
}

pub(crate) fn merge_task(old: Option<&str>, new: &wire::Task) -> Result<String> {
    let mut new = new.clone();
    let in_bin = new.scope.as_ref().is_some_and(wire::ItemScope::is_deleted);
    if in_bin && old.is_some() {
        // The recycle bin replaces its place. We need the old one if the task is restored.
        new.parent_ids = None;
        new.super_task_ids = None;
    }
    // Links have their own table, and the rest repeats other fields or is only for requests.
    let mut drop = vec!["dependencyIds", "briefDescription", "metadata", "hasAttachments"];
    // Wrike leaves these out when they no longer apply, not only when it does not tell them.
    if new.status.as_ref().is_some_and(|s| *s != wire::StatusGroup::Completed) {
        drop.push("completedDate");
    }
    let mut merged = merge(old, &new, &drop)?;
    if new.custom_status_id.is_none()
        && let (Some(old), Some(status)) = (old, &new.status)
        && serde_json::from_str::<wire::Task>(old)?.status.as_ref() != Some(status)
    {
        merged.remove("customStatusId");
    }
    Ok(text(merged))
}

pub(crate) fn merge_folder(old: Option<&str>, new: &wire::Folder) -> Result<String> {
    // Parents and children have their own table. A folder without a project is not a project.
    let mut drop = vec!["parentIds", "childIds", "description", "briefDescription", "metadata"];
    if new.scope.is_some() && new.project.is_none() {
        drop.push("project");
    }
    Ok(text(merge(old, new, &drop)?))
}

pub(crate) fn merge_comment(old: Option<&str>, new: &wire::Comment) -> Result<String> {
    Ok(text(merge(old, new, &[])?))
}

pub(crate) fn merge_attachment(old: Option<&str>, new: &wire::Attachment) -> Result<String> {
    // Public links that expire. They must not be stored.
    Ok(text(merge(old, new, &["url", "previewUrl", "playlistUrl"])?))
}

pub(crate) fn merge_other(old: Option<&str>, new: &impl Serialize) -> Result<String> {
    Ok(text(merge(old, new, &[])?))
}

/// Wrike sends an empty id where it means "none".
pub(crate) fn given(id: &Option<Id>) -> Option<&Id> {
    id.as_ref().filter(|id| !id.is_empty())
}

pub(crate) fn group(group: Option<&wire::StatusGroup>) -> StatusGroup {
    match group {
        Some(wire::StatusGroup::Completed) => StatusGroup::Completed,
        Some(wire::StatusGroup::Deferred) => StatusGroup::Deferred,
        Some(wire::StatusGroup::Cancelled) => StatusGroup::Cancelled,
        Some(wire::StatusGroup::Active | wire::StatusGroup::Unknown(_)) | None => {
            StatusGroup::Active
        }
    }
}

pub(crate) fn importance(importance: Option<&wire::Importance>) -> Importance {
    match importance {
        Some(wire::Importance::High) => Importance::High,
        Some(wire::Importance::Low) => Importance::Low,
        Some(wire::Importance::Normal | wire::Importance::Unknown(_)) | None => Importance::Normal,
    }
}

pub(crate) fn schedule(dates: Option<&wire::TaskDates>) -> Schedule {
    let Some(dates) = dates else { return Schedule::UNSCHEDULED };
    match (&dates.kind, dates.start, dates.due) {
        (Some(wire::DatesType::Milestone), _, Some(due)) => Schedule::Milestone { due },
        (Some(wire::DatesType::Planned), Some(start), Some(due)) => Schedule::Planned {
            start,
            due,
            duration: dates.duration.unwrap_or(0),
            work_on_weekends: dates.work_on_weekends.unwrap_or(false),
        },
        _ => Schedule::Backlog { duration: dates.duration },
    }
}

pub(crate) fn link_kind(kind: Option<&wire::RelationType>) -> LinkKind {
    match kind {
        Some(wire::RelationType::StartToStart) => LinkKind::StartToStart,
        Some(wire::RelationType::FinishToFinish) => LinkKind::FinishToFinish,
        Some(wire::RelationType::StartToFinish) => LinkKind::StartToFinish,
        Some(wire::RelationType::FinishToStart | wire::RelationType::Unknown(_)) | None => {
            LinkKind::FinishToStart
        }
    }
}

/// `None` for a reviewer whose decision is not needed.
pub(crate) fn approval_status(status: Option<&wire::ApprovalStatus>) -> Option<ApprovalStatus> {
    Some(match status {
        Some(wire::ApprovalStatus::Draft) => ApprovalStatus::Draft,
        Some(wire::ApprovalStatus::Approved) => ApprovalStatus::Approved,
        Some(wire::ApprovalStatus::Rejected) => ApprovalStatus::Rejected,
        Some(wire::ApprovalStatus::Cancelled) => ApprovalStatus::Cancelled,
        Some(wire::ApprovalStatus::NotRequired) => return None,
        Some(wire::ApprovalStatus::Pending | wire::ApprovalStatus::Unknown(_)) | None => {
            ApprovalStatus::Pending
        }
    })
}

/// Reads `#RRGGBB`.
pub(crate) fn color(hex: &str) -> Option<Color> {
    let digits = hex.strip_prefix('#').filter(|d| d.len() == 6)?;
    u32::from_str_radix(digits, 16).ok().map(Color)
}

pub(crate) fn contact(id: ContactId, contact: &wire::Contact) -> Contact {
    let part = |text: &Option<String>| text.as_deref().unwrap_or_default().trim().to_owned();
    let (first, last) = (part(&contact.first_name), part(&contact.last_name));
    let initials = [&first, &last]
        .into_iter()
        .filter_map(|name| name.chars().find(|c| c.is_alphanumeric()))
        .flat_map(char::to_uppercase)
        .collect();
    let deactivated = contact
        .profiles
        .as_ref()
        .is_some_and(|p| !p.is_empty() && p.iter().all(|p| p.active == Some(false)));
    Contact {
        id,
        name: format!("{first} {last}").trim().to_owned(),
        initials,
        is_group: contact.kind == Some(wire::ContactType::Group),
        active: contact.deleted != Some(true) && !deactivated,
        mention_key: contact.id.as_str().to_owned(),
    }
}

pub(crate) fn field(
    id: FieldId,
    field: &wire::CustomField,
    color: impl Fn(&str) -> Option<Color>,
) -> Field {
    use wire::CustomFieldType as Type;
    let settings = field.settings.clone().unwrap_or_default();
    // Wrike's documented default.
    let decimals = settings.decimal_places.map_or(2, |n| u8::try_from(n.clamp(0, 20)).unwrap_or(2));
    let options = || match (&settings.options, &settings.values) {
        (Some(options), _) => options
            .iter()
            .map(|o| FieldOption {
                value: o.value.clone(),
                color: o.color.as_deref().and_then(&color),
            })
            .collect(),
        (None, values) => values
            .iter()
            .flatten()
            .map(|value| FieldOption { value: value.clone(), color: None })
            .collect(),
    };
    let kind = match &field.kind {
        Some(Type::Text) => FieldKind::Text,
        Some(Type::Numeric) => FieldKind::Number {
            decimals,
            thousands: settings.use_thousands_separator.unwrap_or(false),
        },
        Some(Type::Percentage) => FieldKind::Percentage { decimals },
        Some(Type::Currency) => FieldKind::Currency {
            code: settings.currency.clone().unwrap_or_else(|| "USD".to_owned()),
            decimals,
        },
        Some(Type::Date) => FieldKind::Date,
        Some(Type::Duration) => FieldKind::Duration,
        Some(Type::Checkbox) => FieldKind::Checkbox,
        Some(Type::DropDown) => FieldKind::Dropdown {
            options: options(),
            allow_other: settings.allow_other_values.unwrap_or(true),
        },
        Some(Type::Multiple) => FieldKind::MultiSelect { options: options() },
        Some(Type::Contacts) => FieldKind::Contacts,
        Some(
            Type::CalculatedNumeric
            | Type::CalculatedDate
            | Type::LinkToDatabase
            | Type::Unknown(_),
        )
        | None => FieldKind::Other,
    };
    // Whether 50 % is written as "50" or "0.5" is not known, so percentages are only shown.
    let unclear = matches!(kind, FieldKind::Other | FieldKind::Percentage { .. });
    Field {
        id,
        title: field.title.clone().unwrap_or_default(),
        kind,
        read_only: unclear
            || settings.read_only == Some(true)
            || settings.mirror_info.is_some()
            || field.archived == Some(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(json: &str) -> wire::Task {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_shorter_answer_keeps_what_a_longer_one_told() {
        let full = task(
            r#"{"id":"T1","title":"Order timber","status":"Active","customStatusId":"S1",
                "description":"<b>oak</b>","responsibleIds":["U1"],"dependencyIds":["L1"]}"#,
        );
        let old = merge_task(None, &full).unwrap();
        let short = task(r#"{"id":"T1","title":"Order oak","status":"Active"}"#);
        let merged = task(&merge_task(Some(&old), &short).unwrap());
        assert_eq!(merged.title.as_deref(), Some("Order oak"));
        assert_eq!(merged.description, full.description);
        assert_eq!(merged.responsible_ids, full.responsible_ids);
        assert_eq!(merged.custom_status_id, full.custom_status_id);
        assert_eq!(merged.dependency_ids, None);
    }

    #[test]
    fn what_no_longer_applies_is_dropped() {
        let done = task(
            r#"{"id":"T1","title":"A","status":"Completed","customStatusId":"S2",
                "completedDate":"2026-03-02T10:00:00Z","parentIds":["F1"]}"#,
        );
        let old = merge_task(None, &done).unwrap();
        let open =
            task(&merge_task(Some(&old), &task(r#"{"id":"T1","status":"Active"}"#)).unwrap());
        assert_eq!(open.completed_date, None);
        assert_eq!(open.custom_status_id, None);

        let deleted = task(r#"{"id":"T1","scope":"RbTask","parentIds":["BIN"]}"#);
        let deleted = task(&merge_task(Some(&old), &deleted).unwrap());
        assert_eq!(deleted.parent_ids, Some(vec![Id::from("F1")]));
    }

    #[test]
    fn expiring_links_are_not_kept() {
        let file: wire::Attachment = serde_json::from_str(
            r#"{"id":"A1","name":"plan.pdf","url":"https://example.com/x",
                "previewUrl":"https://example.com/y"}"#,
        )
        .unwrap();
        assert!(!merge_attachment(None, &file).unwrap().contains("example.com"));
    }

    #[test]
    fn a_planned_task_without_dates_is_treated_as_unscheduled() {
        let dates = wire::TaskDates {
            kind: Some(wire::DatesType::Planned),
            duration: Some(480),
            ..Default::default()
        };
        assert_eq!(schedule(Some(&dates)), Schedule::Backlog { duration: Some(480) });
    }

    #[test]
    fn colours_are_read_strictly() {
        assert_eq!(color("#0a0B0c"), Some(Color(0x0a0b0c)));
        assert_eq!(color("0a0b0c"), None);
        assert_eq!(color("#fff"), None);
    }
}
