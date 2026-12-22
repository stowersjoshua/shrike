//! Conditions on custom fields that are typed, because there is no list to pick from.

use std::rc::Rc;

use gtk::prelude::*;
use model::fields_input::{format_clock_time, parse_clock_time, parse_number};
use model::{Comparison, Condition, Field, FieldKind, Property, Test};

use crate::{describe, picker};

/// How the value of a field is typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    Text,
    Number,
    Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operator {
    Contains,
    Lacks,
    Is,
    MoreThan,
    AtLeast,
    LessThan,
    AtMost,
    Between,
    Empty,
    Filled,
}

impl Operator {
    const TEXT: &[Self] = &[Self::Contains, Self::Lacks, Self::Empty, Self::Filled];
    const AMOUNT: &[Self] = &[
        Self::Is,
        Self::MoreThan,
        Self::AtLeast,
        Self::LessThan,
        Self::AtMost,
        Self::Between,
        Self::Empty,
        Self::Filled,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Contains => "contains",
            Self::Lacks => "does not contain",
            Self::Is => "is",
            Self::MoreThan => "is more than",
            Self::AtLeast => "is at least",
            Self::LessThan => "is less than",
            Self::AtMost => "is at most",
            Self::Between => "is between",
            Self::Empty => "is empty",
            Self::Filled => "is not empty",
        }
    }

    /// How many values have to be typed.
    fn values(self) -> usize {
        match self {
            Self::Empty | Self::Filled => 0,
            Self::Between => 2,
            _ => 1,
        }
    }
}

/// Whether a condition on this field is typed here. All other fields have a picker.
pub(crate) fn is_typed(field: &Field) -> bool {
    match &field.kind {
        FieldKind::Dropdown { options, .. } | FieldKind::MultiSelect { options } => {
            options.is_empty()
        }
        FieldKind::Date | FieldKind::Contacts | FieldKind::Checkbox => false,
        FieldKind::Text
        | FieldKind::Number { .. }
        | FieldKind::Percentage { .. }
        | FieldKind::Currency { .. }
        | FieldKind::Duration
        | FieldKind::Other => true,
    }
}

fn input(kind: &FieldKind) -> Input {
    match kind {
        FieldKind::Number { .. } | FieldKind::Percentage { .. } | FieldKind::Currency { .. } => {
            Input::Number
        }
        FieldKind::Duration => Input::Time,
        _ => Input::Text,
    }
}

/// What the form shows for a condition.
fn typed(condition: &Condition, input: Input) -> Option<(Operator, [String; 2])> {
    let one = |value: f64| match input {
        Input::Time => format_clock_time(value as i64),
        _ => value.to_string(),
    };
    let (operator, first, second) = match &condition.test {
        Test::FieldContains(_, text) => {
            let operator = if condition.negate { Operator::Lacks } else { Operator::Contains };
            (operator, text.clone(), String::new())
        }
        Test::Empty(_) => {
            let operator = if condition.negate { Operator::Filled } else { Operator::Empty };
            (operator, String::new(), String::new())
        }
        Test::FieldCompares(_, comparison) => {
            let (operator, first) = match *comparison {
                Comparison::Equal(value) => (Operator::Is, value),
                Comparison::MoreThan(value) => (Operator::MoreThan, value),
                Comparison::AtLeast(value) => (Operator::AtLeast, value),
                Comparison::LessThan(value) => (Operator::LessThan, value),
                Comparison::AtMost(value) => (Operator::AtMost, value),
                Comparison::Between(first, second) => {
                    return Some((Operator::Between, [one(first), one(second)]));
                }
            };
            (operator, one(first), String::new())
        }
        _ => return None,
    };
    Some((operator, [first, second]))
}

/// The condition that was typed. `None` while something is missing.
fn read(field: &Field, operator: Operator, texts: [&str; 2]) -> Result<Option<Condition>, String> {
    let is = |test| Ok(Some(Condition { negate: false, test }));
    let not = |test| Ok(Some(Condition { negate: true, test }));
    let empty = Test::Empty(Property::Field(field.id));
    match operator {
        Operator::Empty => return is(empty),
        Operator::Filled => return not(empty),
        _ => {}
    }
    let [first, second] = texts.map(str::trim);
    if first.is_empty() && second.is_empty() {
        return Ok(None);
    }
    let contains = || Test::FieldContains(field.id, first.to_owned());
    match operator {
        Operator::Contains => return is(contains()),
        Operator::Lacks => return not(contains()),
        _ => {}
    }
    let value = |text: &str| -> Result<Option<f64>, String> {
        if text.is_empty() {
            return Ok(None);
        }
        let value = match input(&field.kind) {
            Input::Time => parse_clock_time(text).map(|minutes| minutes as f64),
            _ => parse_number(text).map(|number| number.parse().unwrap_or_default()),
        };
        value.map(Some).map_err(|error| error.to_string())
    };
    let (first, second) = (value(first)?, value(second)?);
    let comparison = match (operator, first, second) {
        (Operator::Between, Some(first), Some(second)) => Comparison::Between(first, second),
        (Operator::Between, ..) | (_, None, _) => return Ok(None),
        (Operator::MoreThan, Some(value), _) => Comparison::MoreThan(value),
        (Operator::AtLeast, Some(value), _) => Comparison::AtLeast(value),
        (Operator::LessThan, Some(value), _) => Comparison::LessThan(value),
        (Operator::AtMost, Some(value), _) => Comparison::AtMost(value),
        (_, Some(value), _) => Comparison::Equal(value),
    };
    is(Test::FieldCompares(field.id, comparison))
}

/// Calls `on_change` with each change while one types. `None` takes the condition away.
pub(crate) fn field_form(
    field: &Field,
    old: Option<&Condition>,
    on_change: impl Fn(Option<Condition>) + 'static,
) -> gtk::Popover {
    let kind = input(&field.kind);
    let operators = if kind == Input::Text { Operator::TEXT } else { Operator::AMOUNT };
    let (operator, texts) =
        old.and_then(|old| typed(old, kind)).unwrap_or((operators[0], Default::default()));

    let title = gtk::Label::builder()
        .label(&field.title)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    let names: Vec<&str> = operators.iter().map(|operator| operator.name()).collect();
    let choice = gtk::DropDown::from_strings(&names);
    choice.set_selected(operators.iter().position(|o| *o == operator).unwrap_or(0) as u32);
    choice.set_widget_name("filter-operator");
    describe::set_label(&choice, "Condition");

    let (hint, unit) = match &field.kind {
        FieldKind::Percentage { .. } => ("50", "%"),
        FieldKind::Currency { code, .. } => ("1250.50", code.as_str()),
        FieldKind::Duration => ("1:30, 2h or 45m", ""),
        FieldKind::Number { .. } => ("1250.5", ""),
        _ => ("Text", ""),
    };
    let entry = |name: &str, label: &str, text: &str| {
        // Two of them and the unit have to fit in a row.
        let entry = gtk::Entry::builder().placeholder_text(hint).text(text).hexpand(true);
        let entry = entry.width_chars(if kind == Input::Text { 24 } else { 10 }).build();
        entry.set_widget_name(name);
        describe::set_label(&entry, label);
        entry
    };
    let first = entry("filter-value", "Value", &texts[0]);
    let and = gtk::Label::new(Some("and"));
    let second = entry("filter-value-to", "Second value", &texts[1]);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.append(&first);
    row.append(&and);
    row.append(&second);
    if !unit.is_empty() {
        row.append(&gtk::Label::builder().label(unit).css_classes(["dimmed"]).build());
    }
    let problem = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(30)
        .css_classes(["caption", "error"])
        .visible(false)
        .build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["field-form"])
        .build();
    content.append(&title);
    content.append(&choice);
    content.append(&row);
    content.append(&problem);
    let popover = picker::popover(&picker::fit_narrow(&content));
    popover.set_width_request(280);

    let selected = {
        let choice = choice.downgrade();
        move || {
            let at = choice.upgrade().map_or(0, |choice| choice.selected() as usize);
            operators.get(at).copied().unwrap_or(operators[0])
        }
    };
    let arrange = {
        let selected = selected.clone();
        let (row, and, second) = (row.downgrade(), and.downgrade(), second.downgrade());
        move || {
            let values = selected().values();
            if let (Some(row), Some(and), Some(second)) =
                (row.upgrade(), and.upgrade(), second.upgrade())
            {
                row.set_visible(values > 0);
                and.set_visible(values > 1);
                second.set_visible(values > 1);
            }
        }
    };
    arrange();
    let update = {
        let (field, selected) = (field.clone(), selected.clone());
        let entries = [first.downgrade(), second.downgrade()];
        let problem = problem.downgrade();
        move || {
            let [Some(first), Some(second)] = entries.each_ref().map(|entry| entry.upgrade())
            else {
                return;
            };
            let operator = selected();
            let to = if operator.values() > 1 { second.text() } else { "".into() };
            let condition = read(&field, operator, [&first.text(), &to]);
            if let Some(problem) = problem.upgrade() {
                problem.set_visible(condition.is_err());
                problem.set_label(condition.as_ref().err().map_or("", String::as_str));
            }
            // An older condition must not go on filtering by something that is no longer typed.
            on_change(condition.unwrap_or_default());
        }
    };
    let update = Rc::new(update);
    choice.connect_selected_notify({
        let update = update.clone();
        let entries = [first.downgrade(), second.downgrade()];
        move |_| {
            arrange();
            update();
            let entries = entries.iter().filter_map(|entry| entry.upgrade());
            let mut open = entries.take(selected().values()).collect::<Vec<_>>();
            // Where something is still missing, or else the last one.
            let at = open.iter().position(|entry| entry.text().is_empty());
            let at = at.unwrap_or(open.len().saturating_sub(1));
            if at < open.len() {
                open.swap_remove(at).grab_focus();
            }
        }
    });
    for entry in [&first, &second] {
        let update = update.clone();
        entry.connect_changed(move |_| update());
        let (popover, problem) = (popover.downgrade(), problem.downgrade());
        entry.connect_activate(move |_| {
            let wrong = problem.upgrade().is_some_and(|problem| problem.is_visible());
            if let Some(popover) = popover.upgrade().filter(|_| !wrong) {
                popover.popdown();
            }
        });
    }
    popover.connect_show(move |_| {
        // Without a value to type, the row is hidden and cannot take the focus.
        if !first.grab_focus() {
            choice.grab_focus();
        }
    });
    popover
}

#[cfg(test)]
mod tests {
    use model::FieldId;

    use super::*;

    fn field(kind: FieldKind) -> Field {
        Field { id: FieldId(7), title: "Field".into(), kind, read_only: false }
    }

    #[test]
    fn what_was_typed_can_be_changed_again() {
        let text = field(FieldKind::Text);
        let mass = field(FieldKind::Number { decimals: 0, thousands: true });
        let time = field(FieldKind::Duration);
        for (field, operators, texts) in [
            (&text, Operator::TEXT, ["harbor", ""]),
            (&mass, Operator::AMOUNT, ["1250.5", "3000"]),
            (&time, Operator::AMOUNT, ["1:30", "12:00"]),
            (&time, Operator::AMOUNT, ["-1:30", "-0:45"]),
        ] {
            for operator in operators {
                let texts: [&str; 2] =
                    std::array::from_fn(|at| if at < operator.values() { texts[at] } else { "" });
                let condition = read(field, *operator, texts).expect("valid").expect("complete");
                let (again, shown) = typed(&condition, input(&field.kind)).expect("typed here");
                assert_eq!((again, shown.each_ref().map(String::as_str)), (*operator, texts));
            }
        }
    }

    #[test]
    fn unfinished_conditions_are_none_and_wrong_ones_say_why() {
        let mass = field(FieldKind::Number { decimals: 0, thousands: true });
        assert_eq!(read(&mass, Operator::Between, ["5", ""]), Ok(None));
        assert_eq!(read(&mass, Operator::Is, [" ", ""]), Ok(None));
        assert!(read(&mass, Operator::Is, ["heavy", ""]).is_err());
        let comma = read(&mass, Operator::Is, ["1,5", ""]).expect_err("which one is it");
        assert_eq!(comma, "Use a point for decimals, as in 1250.5.");
    }
}
