//! Conditions in words, for the chips of the filter bar.

use model::{Catalog, Comparison, Condition, FieldId, FieldKind, Property, StatusGroup, Test};

use crate::{format, importance_text, range_text};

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
        Test::FieldContains(id, text) => {
            let verb = if condition.negate { "does not contain" } else { "contains" };
            return (field(id), format!("{verb} “{text}”"));
        }
        Test::FieldCompares(id, comparison) => {
            let kind = catalog.fields.get(id).map(|field| &field.kind);
            let amount = |value: f64| format::field_amount(value, kind);
            let text = match *comparison {
                Comparison::Equal(value) => amount(value),
                Comparison::LessThan(limit) => format!("less than {}", amount(limit)),
                Comparison::AtMost(limit) => format!("at most {}", amount(limit)),
                Comparison::MoreThan(limit) => format!("more than {}", amount(limit)),
                Comparison::AtLeast(limit) => format!("at least {}", amount(limit)),
                Comparison::Between(from, to) => format!("{} to {}", amount(from), amount(to)),
            };
            (field(id), text)
        }
        // "not Yes" is a riddle.
        Test::FieldIsAnyOf(id, values) if is_checkbox(*id, catalog) => {
            let on = values.iter().any(|value| value == CHECKED) != condition.negate;
            return (field(id), if on { "yes" } else { "no" }.into());
        }
        Test::FieldIsAnyOf(id, values) => (field(id), any_of(values.iter().cloned())),
        Test::Empty(property) => {
            let text = if condition.negate { "is not empty" } else { "is empty" };
            return (property_text(*property, catalog), text.into());
        }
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

#[cfg(test)]
mod tests {
    use model::Field;

    use super::*;

    #[test]
    fn conditions_on_fields_read_as_words() {
        let mut catalog = Catalog::default();
        let mut add = |id, title: &str, kind| {
            let field = Field { id: FieldId(id), title: title.into(), kind, read_only: false };
            catalog.fields.insert(field.id, field);
            FieldId(id)
        };
        let supplier = add(1, "Supplier", FieldKind::Text);
        let budget = add(2, "Budget", FieldKind::Currency { code: "EUR".into(), decimals: 2 });
        let done = add(3, "Done", FieldKind::Percentage { decimals: 0 });
        let bench = add(4, "Bench time", FieldKind::Duration);
        let says = |negate, test| {
            let (label, value) = describe_condition(&Condition { negate, test }, &catalog);
            format!("{label} {value}")
        };
        let compares = |field, comparison| says(false, Test::FieldCompares(field, comparison));
        let empty = Test::Empty(Property::Field(supplier));
        assert_eq!(says(false, empty.clone()), "Supplier is empty");
        assert_eq!(says(true, empty), "Supplier is not empty");
        let contains = Test::FieldContains(supplier, "kelp".into());
        assert_eq!(says(true, contains), "Supplier does not contain “kelp”");
        let more = Comparison::MoreThan(12_450.5);
        assert_eq!(compares(budget, more), "Budget more than 12,450.5 EUR");
        assert_eq!(compares(done, Comparison::Between(10.0, 50.0)), "Done 10 % to 50 %");
        assert_eq!(compares(bench, Comparison::AtMost(90.0)), "Bench time at most 1:30");
    }
}
