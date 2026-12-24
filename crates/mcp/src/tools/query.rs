//! Finds tasks by what they are, or counts them.

use std::collections::HashMap;

use jiff::civil::Date;
use model::dates_input::{format_duration, parse_date};
use model::fields_input::{format_clock_time, parse_clock_time, parse_number};
use model::query::{self, Group, Key};
use model::{
    Comparison, Condition, ContactId, DateRange, FieldId, FieldKind, FieldValue, Filter, Property,
    Sort, StatusId, Task, TaskId, Test,
};
use serde_json::{Value, json};

use super::args::{Args, Named, find, find_all, fold, unknown};
use super::show::{
    GROUPS, IMPORTANCE, USUAL_COLUMNS, Writer, compact, read_column, read_field, read_folder,
    read_property, read_word,
};
use super::sight::Sight;
use super::{Said, fit};

/// Tasks in one answer, unless the agent wants another number.
const USUAL: usize = 50;
const MOST: usize = 500;

const DATES: [(&str, Property); 5] = [
    ("start", Property::Start),
    ("due", Property::Due),
    ("created", Property::Created),
    ("updated", Property::Updated),
    ("completed", Property::Completed),
];

const RANGES: [(&str, DateRange); 5] = [
    ("overdue", DateRange::Overdue),
    ("today", DateRange::Today),
    ("this_week", DateRange::ThisWeek),
    ("next_week", DateRange::NextWeek),
    ("this_month", DateRange::ThisMonth),
];

/// What the filter of the views does not have.
#[derive(Debug, Default)]
struct More {
    author: Vec<ContactId>,
    nobody: Option<Vec<ContactId>>,
    parent: Option<TaskId>,
    is_subtask: Option<bool>,
    milestone: Option<bool>,
    /// Fields that have to be one of some numbers.
    amounts: Vec<(FieldId, Vec<f64>)>,
}

impl More {
    fn holds(&self, task: &Task) -> bool {
        let is = |wanted: Option<bool>, value: bool| wanted.is_none_or(|wanted| wanted == value);
        (self.author.is_empty() || task.author.is_some_and(|by| self.author.contains(&by)))
            && self.nobody.as_ref().is_none_or(|people| {
                task.assignees.is_empty() || task.assignees.iter().any(|p| people.contains(p))
            })
            && self.parent.is_none_or(|parent| task.parents.contains(&parent))
            && is(self.is_subtask, !task.parents.is_empty())
            && is(self.milestone, task.schedule.is_milestone())
            && self.amounts.iter().all(|(field, wanted)| {
                let amount = match task.fields.get(field) {
                    Some(FieldValue::Number(text)) => text.trim().parse().ok(),
                    Some(FieldValue::Duration(minutes)) => Some(*minutes as f64),
                    _ => None,
                };
                amount.is_some_and(|amount: f64| wanted.contains(&amount))
            })
    }
}

pub(super) async fn query_tasks(sight: &Sight, mut args: Args) -> Said<Value> {
    let folder = args.take("folder").map(|folder| read_folder(sight, &folder)).transpose()?;
    let (filter, more) = read_filter(sight, &mut args)?;
    let sort = match args.text("sort")? {
        None => Sort::Manual,
        Some(text) => {
            let name = text.strip_prefix('-');
            let property = read_property(sight, name.unwrap_or(&text))?;
            Sort::By { property, descending: name.is_some() }
        }
    };
    let columns = match args.texts("columns")? {
        names if names.is_empty() => USUAL_COLUMNS.to_vec(),
        names => names.iter().map(|name| read_column(sight, name)).collect::<Said<_>>()?,
    };
    let group = args.text("group_by")?.map(|name| read_property(sight, &name)).transpose()?;
    let sum: Vec<FieldId> =
        args.list("sum")?.iter().map(|field| read_field(sight, field)).collect::<Said<_>>()?;
    for field in sum.iter().filter_map(|id| sight.field(*id)) {
        check_amount(Some(&field.kind), &field.title)?;
    }
    let offset = args.count("offset", 0, usize::MAX)?;
    let limit = args.count("limit", USUAL, MOST)?;
    args.done()?;

    let found = sight.tasks(folder).await?;
    let cx = sight.context();
    let mut chosen = query::filter(&found.tasks, &filter, &cx);
    chosen.retain(|at| more.holds(&found.tasks[*at]));
    let mut answer = json!({ "total": chosen.len() });
    let left_out = match folder {
        Some(folder) if sight.is_left_out(folder) => vec![sight.path(folder)],
        Some(_) => Vec::new(),
        None => sight.left_out(),
    };
    if !left_out.is_empty() {
        answer["not_kept_on_this_computer"] = json!(left_out);
    }
    let mut writer = Writer::new(sight);
    if !sum.is_empty() {
        answer["sum"] = sums(&writer, &found.tasks, &chosen, &sum);
    }
    if let Some(property) = group {
        let groups = query::group(&found.tasks, &chosen, property, &cx);
        let groups = same_names_together(groups).into_iter().map(|group| {
            // Its folders can be hidden, also when the task is not.
            let is_hidden = matches!(group.label.key, Key::Folder(id) if !sight.sees_folder(id));
            let name = match group.label.key {
                Key::Folder(id) if !is_hidden => sight.path(id),
                Key::Person(id) => writer.person(id),
                Key::Minutes(minutes) => match property {
                    Property::Duration => format_duration(minutes),
                    _ => format_clock_time(minutes),
                },
                _ => group.label.title,
            };
            let mut row = json!({ "is": name, "tasks": group.tasks.len() });
            if !sum.is_empty() {
                row["sum"] = sums(&writer, &found.tasks, &group.tasks, &sum);
            }
            (!is_hidden).then_some(row)
        });
        let (groups, left) = fit(groups.flatten().collect());
        answer["groups"] = json!(groups);
        if left > 0 {
            answer["groups_left_out"] = json!(left);
        }
        return Ok(answer);
    }
    query::sort(&found.tasks, &mut chosen, sort, &cx);

    let page = chosen.iter().skip(offset).take(limit);
    let rows = page.map(|at| writer.task(&found.tasks[*at], &columns, &found.links)).collect();
    let (rows, _) = fit(rows);
    let next = offset.saturating_add(rows.len());
    if next < chosen.len() && !rows.is_empty() {
        answer["next_offset"] = json!(next);
    }
    answer["tasks"] = json!(rows);
    answer["folders"] = writer.folders();
    Ok(compact(answer))
}

/// Workflows share the names of statuses, and the filter means all with a name as well.
fn same_names_together(groups: Vec<Group>) -> Vec<Group> {
    let mut all: Vec<Group> = Vec::new();
    for group in groups {
        let is_same = |other: &&mut Group| {
            matches!((&other.label.key, &group.label.key), (Key::Status(_), Key::Status(_)))
                && fold(&other.label.title) == fold(&group.label.title)
        };
        match all.iter_mut().find(is_same) {
            Some(other) => other.tasks.extend(group.tasks),
            None => all.push(group),
        }
    }
    all
}

fn sums(writer: &Writer<'_>, tasks: &[Task], chosen: &[usize], fields: &[FieldId]) -> Value {
    let sums = fields.iter().map(|field| {
        let values = chosen.iter().filter_map(|at| tasks[*at].fields.get(field));
        let (mut minutes, mut number) = (None, 0.0);
        for value in values {
            match value {
                FieldValue::Duration(more) => *minutes.get_or_insert(0) += more,
                FieldValue::Number(text) => number += text.trim().parse().unwrap_or(0.0),
                _ => {}
            }
        }
        let sum = match minutes {
            Some(minutes) => json!(format_clock_time(minutes)),
            // Adding decimals makes small errors far behind the point.
            None => json!((number * 1e6_f64).round() / 1e6),
        };
        (writer.field_name(*field), sum)
    });
    Value::Object(sums.collect())
}

fn read_filter(sight: &Sight, args: &mut Args) -> Said<(Filter, More)> {
    let mut filter = Filter { text: args.text("text")?.unwrap_or_default(), conditions: vec![] };
    let mut more = More::default();
    let mut add = |negate, test| filter.conditions.push(Condition { negate, test });

    let statuses = args.list("status")?;
    if !statuses.is_empty() {
        add(false, Test::StatusIn(read_statuses(sight, &statuses)?));
    }
    let groups = args.texts("status_group")?;
    if !groups.is_empty() {
        let read = |text: &String| read_word("status_group", text, &GROUPS);
        add(false, Test::StatusGroupIn(groups.iter().map(read).collect::<Said<_>>()?));
    }
    let importance = args.texts("importance")?;
    if !importance.is_empty() {
        let read = |text: &String| read_word("importance", text, &IMPORTANCE);
        add(false, Test::ImportanceIn(importance.iter().map(read).collect::<Said<_>>()?));
    }
    let mut assignees = args.list("assignee")?;
    if !assignees.is_empty() {
        let before = assignees.len();
        assignees.retain(|value| value != "nobody");
        let people = read_people(sight, &assignees)?;
        if assignees.len() < before {
            more.nobody = Some(people);
        } else {
            add(false, Test::AssignedTo(people));
        }
    }
    more.author = read_people(sight, &args.list("author")?)?;
    more.parent = args.id("parent")?.map(TaskId);
    more.is_subtask = args.flag("is_subtask")?;
    more.milestone = args.flag("milestone")?;
    for (name, property) in DATES {
        if let Some(range) = read_range(sight, args, name)? {
            add(false, Test::DateWithin { property, range });
        }
    }
    for (name, negate) in [("without", false), ("with", true)] {
        for property in args.texts(name)? {
            add(negate, Test::Empty(read_property(sight, &property)?));
        }
    }
    if let Some(mut fields) = args.object("fields")? {
        for (name, value) in fields.rest() {
            let field = read_field(sight, &json!(name))?;
            for test in read_tests(sight, field, &name, value)? {
                match test {
                    FieldTest::Filter(negate, test) => add(negate, test),
                    FieldTest::Amounts(wanted) => more.amounts.push((field, wanted)),
                }
            }
        }
    }
    Ok((filter, more))
}

/// Workflows share names, so all with a name are meant.
fn read_statuses(sight: &Sight, wanted: &[Value]) -> Said<Vec<StatusId>> {
    let statuses = sight.catalog.statuses.values();
    let named: Vec<Named<'_>> =
        statuses.map(|status| Named { id: status.id.0, name: &status.name }).collect();
    let mut found = Vec::new();
    for value in wanted {
        let some = find_all(value, &named);
        if some.is_empty() {
            return Err(unknown("status", value, &named));
        }
        found.extend(some.into_iter().map(StatusId));
    }
    Ok(found)
}

/// "me" is the user.
pub(super) fn read_people(sight: &Sight, wanted: &[Value]) -> Said<Vec<ContactId>> {
    let named = sight.people();
    let read = |value: &Value| match (value == "me", sight.catalog.me) {
        (true, Some(me)) => Ok(me),
        (true, None) => Err("Shrike does not know yet who the user is.".to_owned()),
        (false, _) => find("person", value, &named).map(ContactId),
    };
    wanted.iter().map(read).collect()
}

/// A word such as "this_week", or an object with `from` and `to`.
fn read_range(sight: &Sight, args: &mut Args, name: &str) -> Said<Option<DateRange>> {
    if let Some(mut range) = args.object_or_text(name)? {
        let word = range.text("is")?;
        let result = match word {
            Some(word) => read_word(name, &word, &RANGES)?,
            None => {
                let from = read_day(sight, &mut range, "from")?;
                let to = read_day(sight, &mut range, "to")?;
                DateRange::Between(from, to)
            }
        };
        range.done()?;
        return Ok(Some(result));
    }
    Ok(None)
}

pub(super) fn read_day(sight: &Sight, args: &mut Args, name: &str) -> Said<Option<Date>> {
    let Some(text) = args.text(name)? else { return Ok(None) };
    day(sight, name, &text).map(Some)
}

pub(super) fn day(sight: &Sight, name: &str, text: &str) -> Said<Date> {
    parse_date(text, sight.today(), sight.host.first_weekday())
        .map_err(|error| format!("{name} “{text}”: {error} Dates look like 2027-01-31."))
}

enum FieldTest {
    /// Negated or not.
    Filter(bool, Test),
    /// One of these numbers.
    Amounts(Vec<f64>),
}

/// What a custom field has to be: a value, some values, or conditions.
fn read_tests(sight: &Sight, field: FieldId, name: &str, value: Value) -> Said<Vec<FieldTest>> {
    let test = |negate, test| FieldTest::Filter(negate, test);
    let kind = sight.field(field).map(|field| &field.kind);
    let Value::Object(conditions) = value else {
        return match value {
            Value::Null => Ok(vec![test(false, Test::Empty(Property::Field(field)))]),
            value => is_any_of(sight, field, kind, name, value).map(|test| vec![test]),
        };
    };
    let mut args = Args::new(conditions);
    let mut tests = Vec::new();
    if let Some(value) = args.take("is") {
        tests.push(is_any_of(sight, field, kind, name, value)?);
    }
    if let Some(text) = args.text("contains")? {
        tests.push(test(false, Test::FieldContains(field, text)));
    }
    if let Some(is_empty) = args.flag("empty")? {
        tests.push(test(!is_empty, Test::Empty(Property::Field(field))));
    }
    let from = read_day(sight, &mut args, "from")?;
    let to = read_day(sight, &mut args, "to")?;
    if from.is_some() || to.is_some() {
        if !matches!(kind, Some(FieldKind::Date)) {
            return Err(format!("{name} has no dates, so from and to have no meaning."));
        }
        let property = Property::Field(field);
        let range = DateRange::Between(from, to);
        tests.push(test(false, Test::DateWithin { property, range }));
    }
    let least = args.take("at_least").map(|value| amount(kind, name, &value)).transpose()?;
    let most = args.take("at_most").map(|value| amount(kind, name, &value)).transpose()?;
    if let Some(least) = least {
        tests.push(test(false, Test::FieldCompares(field, Comparison::AtLeast(least))));
    }
    if let Some(most) = most {
        tests.push(test(false, Test::FieldCompares(field, Comparison::AtMost(most))));
    }
    args.done()?;
    match tests.is_empty() {
        true => Err(format!("Say what {name} has to be.")),
        false => Ok(tests),
    }
}

fn is_any_of(
    sight: &Sight,
    field: FieldId,
    kind: Option<&FieldKind>,
    name: &str,
    value: Value,
) -> Said<FieldTest> {
    let values = match value {
        Value::Array(values) => values,
        value => vec![value],
    };
    if is_amount(kind) {
        // "5" and "5.0" are the same number, but not the same text.
        let wanted = values.iter().map(|value| amount(kind, name, value));
        return wanted.collect::<Said<_>>().map(FieldTest::Amounts);
    }
    let mut texts = Vec::new();
    for value in values {
        let text = match (kind, value) {
            (Some(FieldKind::Contacts), value) => {
                let people = read_people(sight, &[value])?;
                let names = people.iter().filter_map(|id| sight.catalog.contacts.get(id));
                names.map(|person| person.name.clone()).collect()
            }
            (Some(FieldKind::Date), Value::String(text)) => day(sight, name, &text)?.to_string(),
            (
                Some(FieldKind::Dropdown { options, .. } | FieldKind::MultiSelect { options }),
                Value::String(text),
            ) => {
                // The options are written as people wrote them once.
                let known = options.iter().find(|o| o.value.eq_ignore_ascii_case(text.trim()));
                known.map_or(text, |option| option.value.clone())
            }
            (_, Value::Bool(is_set)) => if is_set { "Yes" } else { "No" }.to_owned(),
            (_, Value::String(text)) => text,
            (_, Value::Number(number)) => number.to_string(),
            _ => return Err(format!("{name} has to be text, a number, true or false.")),
        };
        texts.push(text);
    }
    Ok(FieldTest::Filter(false, Test::FieldIsAnyOf(field, texts)))
}

/// Whether the values can be added up and compared.
fn is_amount(kind: Option<&FieldKind>) -> bool {
    matches!(
        kind,
        Some(
            FieldKind::Number { .. }
                | FieldKind::Percentage { .. }
                | FieldKind::Currency { .. }
                | FieldKind::Duration
        )
    )
}

/// A zero would look as if it was true.
fn check_amount(kind: Option<&FieldKind>, name: &str) -> Said<()> {
    match is_amount(kind) {
        true => Ok(()),
        false => Err(format!("{name} has no numbers that Shrike can add up or compare.")),
    }
}

/// Durations count in minutes, everything else as it is.
fn amount(kind: Option<&FieldKind>, name: &str, value: &Value) -> Said<f64> {
    check_amount(kind, name)?;
    let text = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        _ => return Err(format!("{name} has to be compared with a number.")),
    };
    if let Some(FieldKind::Duration) = kind {
        let minutes = parse_clock_time(&text).map_err(|error| format!("{name}: {error}"))?;
        return Ok(minutes as f64);
    }
    let number = parse_number(&text).map_err(|error| format!("{name}: {error}"))?;
    number.parse().map_err(|_| format!("{name}: {number} is not a number."))
}

/// How many tasks hold each status, for an overview.
pub(super) fn by_status(sight: &Sight, tasks: &[Task]) -> HashMap<&'static str, usize> {
    let mut count = HashMap::new();
    for task in tasks {
        let group = sight.catalog.status_group(task.status);
        *count.entry(super::show::word(&GROUPS, group)).or_default() += 1;
    }
    count
}
