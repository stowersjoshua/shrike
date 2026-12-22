use std::borrow::Cow;

use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

use super::Context;
use crate::calendar::add_days;
use crate::fields_input::format_clock_time;
use crate::text::{fold, fold_into};
use crate::{DateRange, FieldId, FieldValue, Filter, Property, StatusGroup, Task, Test};

/// Positions of the tasks that match, in the given order.
pub fn filter(tasks: &[Task], filter: &Filter, cx: &Context) -> Vec<usize> {
    let mut matcher = Matcher::new(filter, cx);
    (0..tasks.len()).filter(|&i| matcher.matches(&tasks[i])).collect()
}

/// A filter prepared for many tasks.
#[derive(Debug)]
pub struct Matcher<'a> {
    cx: Context<'a>,
    words: Vec<String>,
    tests: Vec<(bool, Prepared<'a>)>,
    scratch: String,
}

#[derive(Debug)]
enum Prepared<'a> {
    Plain(&'a Test),
    Dates { property: Property, days: Days, only_active: bool },
    Contains(FieldId, String),
}

impl<'a> Matcher<'a> {
    pub fn new(filter: &'a Filter, cx: &Context<'a>) -> Self {
        let tests = filter.conditions.iter().map(|condition| {
            let prepared = match &condition.test {
                Test::DateWithin { property, range } => Prepared::Dates {
                    property: *property,
                    days: Days::new(*range, cx),
                    only_active: *range == DateRange::Overdue,
                },
                Test::FieldContains(field, text) => Prepared::Contains(*field, fold(text)),
                other => Prepared::Plain(other),
            };
            (condition.negate, prepared)
        });
        Self {
            cx: *cx,
            words: filter.text.split_whitespace().map(fold).collect(),
            tests: tests.collect(),
            scratch: String::new(),
        }
    }

    pub fn matches(&mut self, task: &Task) -> bool {
        let Self { cx, words, tests, scratch } = self;
        // The conditions are cheaper than the text, so they go first.
        if !tests.iter().all(|(negate, test)| test.holds(task, cx, scratch) != *negate) {
            return false;
        }
        if words.is_empty() {
            return true;
        }
        fold_into(&task.title, scratch);
        words.iter().all(|word| scratch.contains(word.as_str()))
    }
}

impl Prepared<'_> {
    fn holds(&self, task: &Task, cx: &Context, scratch: &mut String) -> bool {
        match self {
            Self::Plain(test) => plain(test, task, cx),
            Self::Dates { property, days, only_active } => {
                days.contain(property, task)
                    && !(*only_active
                        && cx.catalog.status_group(task.status) != StatusGroup::Active)
            }
            Self::Contains(field, wanted) => task.fields.get(field).is_some_and(|value| {
                fold_into(&field_text(value, cx), scratch);
                scratch.contains(wanted.as_str())
            }),
        }
    }
}

fn plain(test: &Test, task: &Task, cx: &Context) -> bool {
    match test {
        Test::StatusIn(statuses) => statuses.contains(&task.status),
        Test::StatusGroupIn(groups) => groups.contains(&cx.catalog.status_group(task.status)),
        Test::AssignedTo(people) if people.is_empty() => task.assignees.is_empty(),
        Test::AssignedTo(people) => task.assignees.iter().any(|p| people.contains(p)),
        Test::ImportanceIn(levels) => levels.contains(&task.importance),
        Test::FieldIsAnyOf(field, wanted) => match task.fields.get(field) {
            None => false,
            Some(FieldValue::Choices(chosen)) => chosen.iter().any(|c| wanted.contains(c)),
            Some(FieldValue::Contacts(people)) => {
                people.iter().any(|p| wanted.iter().any(|name| name == cx.person(*p)))
            }
            Some(value) => {
                let text = field_text(value, cx);
                wanted.iter().any(|w| *w == text)
            }
        },
        Test::FieldCompares(field, comparison) => {
            task.fields.get(field).and_then(amount).is_some_and(|value| comparison.holds(value))
        }
        Test::Empty(property) => is_empty(task, *property),
        // Prepared in `Matcher::new`.
        Test::DateWithin { .. } | Test::FieldContains(..) => false,
    }
}

/// What can be compared as a number.
fn amount(value: &FieldValue) -> Option<f64> {
    match value {
        FieldValue::Number(text) => {
            text.trim().parse().ok().filter(|value: &f64| value.is_finite())
        }
        FieldValue::Duration(minutes) => Some(*minutes as f64),
        _ => None,
    }
}

fn is_empty(task: &Task, property: Property) -> bool {
    match property {
        Property::Title => task.title.trim().is_empty(),
        Property::Assignees => task.assignees.is_empty(),
        Property::Start => task.schedule.start().is_none(),
        Property::Due => task.schedule.due().is_none(),
        Property::Duration => task.schedule.duration().is_none(),
        Property::Folders => task.folders.is_empty(),
        Property::Author => task.author.is_none(),
        Property::Completed => task.completed.is_none(),
        Property::Field(field) => !task.fields.contains_key(&field),
        Property::Status | Property::Importance | Property::Created | Property::Updated => false,
    }
}

/// The plain text of a custom field, for searching and for copying. Not formatted for display.
pub fn field_text<'t>(value: &'t FieldValue, cx: &Context<'t>) -> Cow<'t, str> {
    match value {
        FieldValue::Text(text)
        | FieldValue::Number(text)
        | FieldValue::Choice(text)
        | FieldValue::Raw(text) => Cow::Borrowed(text),
        FieldValue::Date(date) => Cow::Owned(date.to_string()),
        FieldValue::Duration(minutes) => Cow::Owned(format_clock_time(*minutes)),
        FieldValue::Checkbox(true) => Cow::Borrowed("Yes"),
        FieldValue::Checkbox(false) => Cow::Borrowed("No"),
        FieldValue::Choices(choices) => Cow::Owned(choices.join(", ")),
        FieldValue::Contacts(people) => {
            let names: Vec<&str> = people.iter().map(|p| cx.person(*p)).collect();
            Cow::Owned(names.join(", "))
        }
    }
}

/// A range of days, both ends inclusive.
#[derive(Debug)]
struct Days {
    first: Option<Date>,
    last: Option<Date>,
    /// The same range as moments: the second one is the start of the day after `last`.
    from: Option<Timestamp>,
    until: Option<Timestamp>,
}

impl Days {
    fn new(range: DateRange, cx: &Context) -> Self {
        let today = cx.today;
        let week = week_start(today, cx.first_weekday);
        let (first, last) = match range {
            DateRange::Between(first, last) => (first, last),
            DateRange::Overdue => (None, Some(add_days(today, -1))),
            DateRange::Today => (Some(today), Some(today)),
            DateRange::ThisWeek => (Some(week), Some(add_days(week, 6))),
            DateRange::NextWeek => (Some(add_days(week, 7)), Some(add_days(week, 13))),
            DateRange::ThisMonth => (Some(today.first_of_month()), Some(today.last_of_month())),
            DateRange::NextDays(days) => (Some(today), Some(add_days(today, i64::from(days)))),
        };
        Self {
            first,
            last,
            from: first.and_then(|day| midnight(day, cx.zone)),
            until: last.and_then(|day| midnight(add_days(day, 1), cx.zone)),
        }
    }

    fn contain(&self, property: &Property, task: &Task) -> bool {
        let date = match property {
            Property::Start => task.schedule.start(),
            Property::Due => task.schedule.due(),
            Property::Field(field) => match task.fields.get(field) {
                Some(FieldValue::Date(date)) => Some(*date),
                _ => None,
            },
            Property::Created => return self.contain_moment(Some(task.created)),
            Property::Updated => return self.contain_moment(Some(task.updated)),
            Property::Completed => return self.contain_moment(task.completed),
            _ => None,
        };
        date.is_some_and(|date| {
            self.first.is_none_or(|first| first <= date)
                && self.last.is_none_or(|last| date <= last)
        })
    }

    fn contain_moment(&self, at: Option<Timestamp>) -> bool {
        at.is_some_and(|at| {
            self.from.is_none_or(|from| from <= at) && self.until.is_none_or(|until| at < until)
        })
    }
}

fn midnight(day: Date, zone: &TimeZone) -> Option<Timestamp> {
    day.to_zoned_datetime(zone.clone()).ok().map(|start| start.timestamp())
}

/// The first day of the week that contains `day`.
pub fn week_start(day: Date, first_weekday: Weekday) -> Date {
    add_days(day, -i64::from(first_weekday.until(day.weekday())))
}
