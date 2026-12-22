use std::cmp::Ordering;
use std::collections::HashMap;

use jiff::civil::Date;

use super::Context;
use super::filter::{field_text, week_start};
use super::sort::{Keys, Kind, MISSING, SortKey, importance, number, options_of};
use crate::calendar::add_days;
use crate::{
    Color, ContactId, FieldId, FieldValue, FolderId, Importance, Property, StatusGroup, StatusId,
    Task,
};

/// Tasks that share a value.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub label: Label,
    /// Positions in the slice of tasks, in the order they were given.
    pub tasks: Vec<usize>,
}

/// What the tasks of a group have in common, and how to show it.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub key: Key,
    pub title: String,
    pub color: Option<Color>,
}

/// The shared value. Dropping a task into a group sets this value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Status(StatusId),
    Person(ContactId),
    Folder(FolderId),
    Importance(Importance),
    /// For the due date.
    When(When),
    /// For every other date: the first day of the month.
    Month(Date),
    /// Working minutes for [`Property::Duration`], clock minutes for a duration field.
    Minutes(i64),
    Checkbox(bool),
    /// The text of a title or custom field.
    Text(String),
    /// The task has no value.
    Empty,
}

/// How soon something is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum When {
    /// In the past, and no longer active.
    Earlier,
    Overdue,
    Today,
    /// After today, until Sunday.
    ThisWeek,
    Later,
}

impl When {
    pub fn title(self) -> &'static str {
        match self {
            Self::Earlier => "Earlier",
            Self::Overdue => "Overdue",
            Self::Today => "Today",
            Self::ThisWeek => "This week",
            Self::Later => "Later",
        }
    }

    /// `None` if the task has no due date.
    pub fn of(task: &Task, cx: &Context) -> Option<Self> {
        let due = task.schedule.due()?;
        Some(match due.cmp(&cx.today) {
            Ordering::Less => {
                if cx.catalog.status_group(task.status) == StatusGroup::Active {
                    Self::Overdue
                } else {
                    Self::Earlier
                }
            }
            Ordering::Equal => Self::Today,
            Ordering::Greater if due <= add_days(week_start(cx.today), 6) => Self::ThisWeek,
            Ordering::Greater => Self::Later,
        })
    }
}

/// Groups tasks by a property. Tasks keep the order of `indices`.
///
/// Groups are in the property's own order, with tasks that have no value in the last one. A task
/// with several assignees, folders or choices is in the group of each of them.
pub fn group(tasks: &[Task], indices: &[usize], property: Property, cx: &Context) -> Vec<Group> {
    let mut keys = Keys::new(property, cx, 0);
    let mut places: HashMap<Key, usize> = HashMap::new();
    let mut groups: Vec<(SortKey, Group)> = Vec::new();
    let mut found = Vec::new();
    for &index in indices {
        find_keys(&tasks[index], property, cx, &mut found);
        for key in found.drain(..) {
            let place = match places.get(&key) {
                Some(place) => *place,
                None => {
                    let label = label(key.clone(), property, cx);
                    let order = order(&label, property, &mut keys);
                    groups.push((order, Group { label, tasks: Vec::new() }));
                    places.insert(key, groups.len() - 1);
                    groups.len() - 1
                }
            };
            let members = &mut groups[place].1.tasks;
            // The same value twice in one task must not show the task twice.
            if members.last() != Some(&index) {
                members.push(index);
            }
        }
    }
    groups.sort_by(|(a, x), (b, y)| {
        keys.compare(a, b).then_with(|| x.label.title.cmp(&y.label.title))
    });
    groups.into_iter().map(|(_, group)| group).collect()
}

/// Always gives at least one key.
fn find_keys(task: &Task, property: Property, cx: &Context, out: &mut Vec<Key>) {
    let month = |at: jiff::Timestamp| Key::Month(cx.zone.to_datetime(at).date().first_of_month());
    match property {
        Property::Title => out.push(text(&task.title)),
        Property::Status => out.push(Key::Status(task.status)),
        Property::Assignees => out.extend(task.assignees.iter().map(|id| Key::Person(*id))),
        Property::Folders => out.extend(task.folders.iter().map(|id| Key::Folder(*id))),
        Property::Author => out.extend(task.author.map(Key::Person)),
        Property::Importance => out.push(Key::Importance(task.importance)),
        Property::Start => {
            out.extend(task.schedule.start().map(|date| Key::Month(date.first_of_month())));
        }
        Property::Due => out.extend(When::of(task, cx).map(Key::When)),
        Property::Duration => out.extend(task.schedule.duration().map(Key::Minutes)),
        Property::Created => out.push(month(task.created)),
        Property::Updated => out.push(month(task.updated)),
        Property::Completed => out.extend(task.completed.map(month)),
        Property::Field(field) => match task.fields.get(&field) {
            None => {}
            Some(FieldValue::Contacts(people)) => {
                out.extend(people.iter().map(|id| Key::Person(*id)));
            }
            Some(FieldValue::Choices(choices)) => out.extend(choices.iter().map(|c| text(c))),
            Some(FieldValue::Checkbox(on)) => out.push(Key::Checkbox(*on)),
            Some(FieldValue::Date(date)) => out.push(Key::Month(date.first_of_month())),
            Some(FieldValue::Duration(minutes)) => out.push(Key::Minutes(*minutes)),
            Some(value) => out.push(text(&field_text(value, cx))),
        },
    }
    if out.is_empty() {
        out.push(Key::Empty);
    }
}

fn text(value: &str) -> Key {
    let value = value.trim();
    if value.is_empty() { Key::Empty } else { Key::Text(value.to_owned()) }
}

pub(super) fn label(key: Key, property: Property, cx: &Context) -> Label {
    let title = match &key {
        Key::Status(id) => cx.status(*id).to_owned(),
        Key::Person(id) => cx.person(*id).to_owned(),
        Key::Folder(id) => cx.folder(*id).to_owned(),
        Key::Importance(Importance::High) => "High".to_owned(),
        Key::Importance(Importance::Normal) => "Normal".to_owned(),
        Key::Importance(Importance::Low) => "Low".to_owned(),
        Key::When(when) => when.title().to_owned(),
        Key::Month(first) => first.strftime("%B %Y").to_string(),
        Key::Minutes(minutes) => match property {
            Property::Duration => days_text(*minutes),
            _ => field_text(&FieldValue::Duration(*minutes), cx).into_owned(),
        },
        Key::Checkbox(true) => "Yes".to_owned(),
        Key::Checkbox(false) => "No".to_owned(),
        Key::Text(text) => text.clone(),
        Key::Empty => empty_title(property).to_owned(),
    };
    let color = match (&key, property) {
        (Key::Status(id), _) => cx.catalog.statuses.get(id).map(|s| s.color),
        (Key::Text(value), Property::Field(field)) => option_color(field, value, cx),
        _ => None,
    };
    Label { key, title, color }
}

/// Working time in days, such as "1.5 days".
fn days_text(minutes: i64) -> String {
    let hundredths = (minutes * 100 + crate::MINUTES_PER_DAY / 2) / crate::MINUTES_PER_DAY;
    let text = format!("{}.{:02}", hundredths / 100, hundredths % 100);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "1" { "1 day".to_owned() } else { format!("{text} days") }
}

fn option_color(field: FieldId, value: &str, cx: &Context) -> Option<Color> {
    let options = options_of(cx.catalog.fields.get(&field));
    options.iter().find(|option| option.value == value)?.color
}

fn empty_title(property: Property) -> &'static str {
    match property {
        Property::Title => "No title",
        Property::Status => "No status",
        Property::Assignees => "Nobody assigned",
        Property::Start => "No start date",
        Property::Due => "No date",
        Property::Folders => "Only a subtask",
        Property::Author => "Unknown author",
        Property::Completed => "Not completed",
        Property::Duration
        | Property::Importance
        | Property::Created
        | Property::Updated
        | Property::Field(_) => "No value",
    }
}

fn order(label: &Label, property: Property, keys: &mut Keys) -> SortKey {
    match &label.key {
        Key::Status(id) => keys.status(*id),
        Key::Person(_) | Key::Folder(_) => keys.text([label.title.as_str()]),
        Key::Importance(level) => importance(*level),
        Key::When(when) => number(*when as i64),
        Key::Month(first) => number(i64::from(first.year()) * 12 + i64::from(first.month())),
        Key::Minutes(minutes) => number(*minutes),
        Key::Checkbox(on) => number(i64::from(!on)),
        Key::Text(text) => match property {
            Property::Field(_) => {
                let number = keys.field(&FieldValue::Number(text.clone()));
                let choice = keys.field(&FieldValue::Choice(text.clone()));
                // Options first, then numbers by value, then text.
                if choice.kind == Kind::Number { choice } else { number }
            }
            _ => keys.text([text.as_str()]),
        },
        Key::Empty => MISSING,
    }
}
