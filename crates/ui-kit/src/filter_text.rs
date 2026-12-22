//! Conditions in words, for the chips of the filter bar.

use model::{Catalog, Condition, FieldId, FieldKind, Property, StatusGroup, Test};

use crate::{importance_text, range_text};

/// How `model` writes a checkbox that is on.
pub(crate) const CHECKED: &str = "Yes";

fn is_checkbox(id: FieldId, catalog: &Catalog) -> bool {
    catalog.fields.get(&id).is_some_and(|field| field.kind == FieldKind::Checkbox)
}

/// A condition as the two parts of a chip: "Status" and "In Review or Blocked".
pub fn describe_condition(condition: &Condition, catalog: &Catalog) -> (String, String) {
    let field = |id: &FieldId| {
        catalog.fields.get(id).map_or_else(|| "Unknown field".to_owned(), |f| f.title.clone())
    };
    let (label, value) = match &condition.test {
        Test::StatusIn(ids) => {
            let names = ids.iter().filter_map(|id| catalog.statuses.get(id));
            ("Status".into(), any_of(names.map(|status| status.name.clone())))
        }
        Test::StatusGroupIn(groups) => {
            ("Status".into(), any_of(groups.iter().map(|group| group_text(*group).to_owned())))
        }
        Test::AssignedTo(ids) if ids.is_empty() => ("Assignee".into(), "nobody".into()),
        Test::AssignedTo(ids) => {
            let names = ids.iter().filter_map(|id| catalog.contacts.get(id));
            ("Assignee".into(), any_of(names.map(|contact| contact.name.clone())))
        }
        Test::DateWithin { property, range } => {
            (property_text(*property, catalog), range_text(*range))
        }
        Test::ImportanceIn(levels) => {
            ("Importance".into(), any_of(levels.iter().map(|i| importance_text(*i).to_owned())))
        }
        Test::FieldContains(id, text) => (field(id), format!("contains “{text}”")),
        // "not Yes" is a riddle.
        Test::FieldIsAnyOf(id, values) if is_checkbox(*id, catalog) => {
            let on = values.iter().any(|value| value == CHECKED) != condition.negate;
            return (field(id), if on { "yes" } else { "no" }.into());
        }
        Test::FieldIsAnyOf(id, values) => (field(id), any_of(values.iter().cloned())),
        Test::Empty(property) => (property_text(*property, catalog), "is empty".into()),
    };
    if condition.negate { (label, format!("not {value}")) } else { (label, value) }
}

fn any_of(names: impl Iterator<Item = String>) -> String {
    let names: Vec<_> = names.collect();
    match names.as_slice() {
        [] => "unknown".into(),
        [one] => one.clone(),
        [one, other] => format!("{one} or {other}"),
        [one, rest @ ..] => format!("{one} or {} others", rest.len()),
    }
}

fn group_text(group: StatusGroup) -> &'static str {
    match group {
        StatusGroup::Active => "active",
        StatusGroup::Completed => "completed",
        StatusGroup::Deferred => "deferred",
        StatusGroup::Canceled => "canceled",
    }
}

/// Name of a property, as in a column header.
pub fn property_text(property: Property, catalog: &Catalog) -> String {
    match property {
        Property::Title => "Title",
        Property::Status => "Status",
        Property::Assignees => "Assignee",
        Property::Start => "Start",
        Property::Due => "Due",
        Property::Duration => "Days",
        Property::Importance => "Importance",
        Property::Folders => "Location",
        Property::Author => "Author",
        Property::Created => "Created",
        Property::Updated => "Changed",
        Property::Completed => "Completed",
        Property::Field(id) => {
            return catalog
                .fields
                .get(&id)
                .map_or_else(|| "Unknown field".into(), |field| field.title.clone());
        }
    }
    .into()
}
