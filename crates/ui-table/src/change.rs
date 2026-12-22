//! Turns what the user chose into edits. One choice for many tasks is one batch, so one undo.

use jiff::civil::Date;
use model::dates_input::{format_duration, parse_duration};
use model::query::{Key, When};
use model::{
    Catalog, ContactId, Edit, EditBatch, Field, FieldId, FieldKind, FieldValue, FolderId,
    Importance, MINUTES_PER_DAY, NewTask, Property, Schedule, StatusGroup, StatusId, Task, TaskId,
};
use ui_kit::{format, importance_text};

/// A batch and what to say when it is stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub done: String,
    pub batch: EditBatch,
}

impl Change {
    /// `None` if there is nothing to change, so that no empty step gets into the undo history.
    fn new(what: &str, tasks: usize, edits: Vec<Edit>) -> Option<Self> {
        if edits.is_empty() {
            return None;
        }
        let done = match tasks {
            1 => what.to_owned(),
            many => format!("{what} for {many} tasks"),
        };
        Some(Self { batch: EditBatch { label: done.clone(), edits }, done })
    }

    /// One edit per task that `edit` has something to change on.
    fn each(what: &str, tasks: &[Task], edit: impl Fn(&Task) -> Option<Edit>) -> Option<Self> {
        let edits: Vec<_> = tasks.iter().filter_map(edit).collect();
        Self::new(what, edits.len(), edits)
    }
}

/// Tasks of another workflow do not have the status and stay as they are.
pub fn status(tasks: &[Task], to: StatusId, catalog: &Catalog) -> Option<Change> {
    let workflow = |id: StatusId| catalog.statuses.get(&id).map(|status| status.workflow);
    let name = catalog.statuses.get(&to).map_or("another status", |status| status.name.as_str());
    Change::each(&format!("Status set to {name}"), tasks, |task| {
        let fits = task.status != to && workflow(task.status) == workflow(to);
        fits.then_some(Edit::SetStatus(task.id, to))
    })
}

/// Marks tasks as done, each with the first completed status of its own workflow.
pub fn complete(tasks: &[Task], catalog: &Catalog) -> Option<Change> {
    let what = match tasks {
        [task] => format!("Completed “{}”", task.title),
        _ => "Completed".to_owned(),
    };
    Change::each(&what, tasks, |task| {
        let workflow = catalog.statuses.get(&task.status)?.workflow;
        let statuses = &catalog.workflows.get(&workflow)?.statuses;
        let done = statuses
            .iter()
            .filter_map(|id| catalog.statuses.get(id))
            .find(|status| status.group == StatusGroup::Completed && !status.hidden)?;
        (task.status != done.id).then_some(Edit::SetStatus(task.id, done.id))
    })
}

pub fn importance(tasks: &[Task], to: Importance) -> Option<Change> {
    Change::each(&format!("Importance set to {}", importance_text(to)), tasks, |task| {
        (task.importance != to).then_some(Edit::SetImportance(task.id, to))
    })
}

/// What all of these tasks have in common, in the order of the first.
pub fn common<T: Clone + PartialEq>(tasks: &[Task], of: impl Fn(&Task) -> &[T]) -> Vec<T> {
    let Some((first, rest)) = tasks.split_first() else { return Vec::new() };
    let mut shared = of(first).to_vec();
    shared.retain(|value| rest.iter().all(|task| of(task).contains(value)));
    shared
}

/// `after` replaces what the tasks had in common. What only some of them have stays.
fn members<T: Copy + PartialEq>(
    what: &str,
    tasks: &[Task],
    after: &[T],
    of: impl Fn(&Task) -> &[T],
    add: impl Fn(TaskId, T) -> Edit,
    remove: impl Fn(TaskId, T) -> Edit,
) -> Option<Change> {
    let before = common(tasks, &of);
    let mut edits = Vec::new();
    let mut changed = 0;
    for task in tasks {
        let known = edits.len();
        // Adding goes first: a task must never be without any place.
        let added = after.iter().filter(|value| !before.contains(value));
        edits.extend(added.filter(|v| !of(task).contains(v)).map(|value| add(task.id, *value)));
        let removed = before.iter().filter(|value| !after.contains(value));
        edits.extend(removed.map(|value| remove(task.id, *value)));
        changed += usize::from(edits.len() > known);
    }
    Change::new(what, changed, edits)
}

pub fn people(tasks: &[Task], after: &[ContactId]) -> Option<Change> {
    members(
        "Assignees changed",
        tasks,
        after,
        |task| &task.assignees,
        Edit::AddAssignee,
        Edit::RemoveAssignee,
    )
}

pub fn folders(tasks: &[Task], after: &[FolderId]) -> Option<Change> {
    members("Location changed", tasks, after, |t| &t.folders, Edit::AddFolder, Edit::RemoveFolder)
}

/// Sets the start or due date as typed. `None` clears it.
pub fn date(
    tasks: &[Task],
    property: Property,
    to: Option<Date>,
    catalog: &Catalog,
    today: Date,
) -> Option<Change> {
    let name = if property == Property::Start { "Start date" } else { "Due date" };
    let what = match to {
        Some(to) => format!("{name} set to {}", format::short_date(to, today)),
        None => format!("{name} removed"),
    };
    schedules(&what, tasks, |schedule| match property {
        Property::Start => catalog.calendar.set_start(schedule, to),
        _ => catalog.calendar.set_due(schedule, to),
    })
}

/// Moves tasks by working days, keeping their durations. Tasks without dates stay as they are.
pub fn shift(tasks: &[Task], days: i64, catalog: &Catalog) -> Option<Change> {
    let count = format::count(usize::try_from(days.unsigned_abs()).unwrap_or(0), "working day");
    let direction = if days < 0 { "earlier" } else { "later" };
    schedules(&format!("Moved {count} {direction}"), tasks, |schedule| {
        catalog.calendar.move_by(schedule, days)
    })
}

fn schedules(what: &str, tasks: &[Task], to: impl Fn(Schedule) -> Schedule) -> Option<Change> {
    Change::each(what, tasks, |task| {
        let new = to(task.schedule);
        (new != task.schedule).then_some(Edit::SetSchedule(task.id, new))
    })
}

/// Working days to move by, from text such as `3`, `-2d` or `1w`.
pub fn parse_shift(text: &str) -> Option<i64> {
    let text = text.trim();
    let (sign, rest) = match text.strip_prefix(['-', '−']) {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let minutes = parse_duration(rest)?;
    (minutes % MINUTES_PER_DAY == 0 && minutes > 0).then_some(sign * minutes / MINUTES_PER_DAY)
}

/// A value in a format that is not understood is shown, but never written over.
pub fn is_unknown(task: &Task, field: FieldId) -> bool {
    matches!(task.fields.get(&field), Some(FieldValue::Raw(_)))
}

pub fn field(tasks: &[Task], field: &Field, to: &Option<FieldValue>) -> Option<Change> {
    let what = if to.is_some() { "changed" } else { "cleared" };
    Change::each(&format!("{} {what}", field.title), tasks, |task| {
        (task.fields.get(&field.id) != to.as_ref() && !is_unknown(task, field.id))
            .then(|| Edit::SetField(task.id, field.id, to.clone()))
    })
}

/// Like `members`, for a field that holds several values.
fn merged<T: Clone + PartialEq>(now: &[T], before: &[T], after: &[T]) -> Vec<T> {
    let kept = now.iter().filter(|value| after.contains(value) || !before.contains(value));
    let mut merged: Vec<T> = kept.cloned().collect();
    merged.extend(after.iter().filter(|v| !before.contains(v) && !now.contains(v)).cloned());
    merged
}

/// Sets a field with several options, or several people. `before` is what the tasks had in
/// common; what only some of them have stays.
pub fn field_values(
    tasks: &[Task],
    field: &Field,
    before: &Values,
    after: &Values,
) -> Option<Change> {
    Change::each(&format!("{} changed", field.title), tasks, |task| {
        let now = Values::of(task, field.id, after);
        let new = match (&now, before, after) {
            (Values::Choices(now), Values::Choices(before), Values::Choices(after)) => {
                Values::Choices(merged(now, before, after))
            }
            (Values::People(now), Values::People(before), Values::People(after)) => {
                Values::People(merged(now, before, after))
            }
            _ => return None,
        };
        (new != now && !is_unknown(task, field.id))
            .then(|| Edit::SetField(task.id, field.id, new.into_field()))
    })
}

/// Several values of a custom field.
#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    Choices(Vec<String>),
    People(Vec<ContactId>),
}

impl Values {
    /// The values of a task, of the same kind as `like`.
    fn of(task: &Task, field: FieldId, like: &Self) -> Self {
        match (task.fields.get(&field), like) {
            (Some(FieldValue::Choices(values)), Self::Choices(_)) => Self::Choices(values.clone()),
            (Some(FieldValue::Contacts(ids)), Self::People(_)) => Self::People(ids.clone()),
            (_, Self::Choices(_)) => Self::Choices(Vec::new()),
            (_, Self::People(_)) => Self::People(Vec::new()),
        }
    }

    fn into_field(self) -> Option<FieldValue> {
        match self {
            Self::Choices(values) if values.is_empty() => None,
            Self::People(ids) if ids.is_empty() => None,
            Self::Choices(values) => Some(FieldValue::Choices(values)),
            Self::People(ids) => Some(FieldValue::Contacts(ids)),
        }
    }
}

pub fn delete(tasks: &[Task]) -> Option<Change> {
    let what = match tasks {
        [task] => format!("Moved “{}” to the recycle bin", task.title),
        many => format!("Moved {} tasks to the recycle bin", many.len()),
    };
    let edits: Vec<_> = tasks.iter().map(|task| Edit::DeleteTask(task.id)).collect();
    // The number is in the sentence already.
    Change::new(&what, 1, edits)
}

/// What is typed into a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Typed {
    Title,
    Duration,
    Field(FieldId),
}

impl Typed {
    /// How the value reads in the entry when typing starts.
    pub fn text(self, task: &Task) -> String {
        match self {
            Self::Title => task.title.clone(),
            Self::Duration => task.schedule.duration().map(format_duration).unwrap_or_default(),
            Self::Field(id) => match task.fields.get(&id) {
                Some(FieldValue::Text(text) | FieldValue::Number(text) | FieldValue::Raw(text)) => {
                    text.clone()
                }
                Some(FieldValue::Choice(text)) => text.clone(),
                Some(FieldValue::Duration(minutes)) => clock_text(*minutes),
                _ => String::new(),
            },
        }
    }

    /// `Ok(None)` if the value is already this one. The error says what to type instead.
    pub fn change(
        self,
        text: &str,
        task: &Task,
        catalog: &Catalog,
    ) -> Result<Option<Change>, String> {
        let text = text.trim();
        let one = std::slice::from_ref(task);
        match self {
            Self::Title if text.is_empty() => Err("A task needs a title.".to_owned()),
            Self::Title => {
                let edit = (text != task.title).then(|| Edit::SetTitle(task.id, text.to_owned()));
                Ok(Change::new("Title changed", 1, edit.into_iter().collect()))
            }
            Self::Duration => {
                let to = if text.is_empty() {
                    match task.schedule {
                        Schedule::Backlog { .. } => Schedule::UNSCHEDULED,
                        _ => return Err("A task with dates needs a duration.".to_owned()),
                    }
                } else {
                    let minutes =
                        parse_duration(text).ok_or("Not a duration. Try 3, 0.5d, 4h or 2w.")?;
                    if task.schedule.is_milestone() {
                        return Err("A milestone has no duration. Set a start date first.".into());
                    }
                    catalog.calendar.set_duration(task.schedule, minutes)
                };
                Ok(schedules("Duration changed", one, |_| to))
            }
            Self::Field(id) => {
                let known = catalog.fields.get(&id).ok_or("This field no longer exists.")?;
                Ok(field(one, known, &parse_field(text, &known.kind)?))
            }
        }
    }
}

/// Reads a custom field's value. Empty text clears the field.
pub fn parse_field(text: &str, kind: &FieldKind) -> Result<Option<FieldValue>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(match kind {
        FieldKind::Number { .. } | FieldKind::Percentage { .. } | FieldKind::Currency { .. } => {
            FieldValue::Number(parse_number(text).ok_or("Not a number. Try 1250.5.")?)
        }
        FieldKind::Duration => {
            FieldValue::Duration(parse_clock(text).ok_or("Not a time. Try 1:30, 2h or 45m.")?)
        }
        FieldKind::Dropdown { .. } => FieldValue::Choice(text.to_owned()),
        FieldKind::Text => FieldValue::Text(text.to_owned()),
        _ => return Err("This field cannot be typed.".to_owned()),
    }))
}

/// Plain decimal text. A comma is accepted only where it can mean nothing but thousands.
fn parse_number(text: &str) -> Option<String> {
    let text = text.trim_end_matches('%').trim().replace([' ', '\u{a0}'], "").replace('−', "-");
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text.as_str()),
    };
    let (whole, rest) = digits.split_once('.').map_or((digits, None), |(a, b)| (a, Some(b)));
    let groups: Vec<_> = whole.split(',').collect();
    let grouped = groups.len() == 1
        || (!groups[0].is_empty() && groups[0].len() <= 3)
            && groups[1..].iter().all(|group| group.len() == 3);
    let whole = groups.concat();
    let is_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let some = !whole.is_empty() || rest.is_some_and(|rest| !rest.is_empty());
    if !grouped || !some || !is_digits(&whole) || !rest.is_none_or(is_digits) {
        return None;
    }
    let whole = if whole.is_empty() { "0" } else { whole.as_str() };
    Some(match rest.filter(|rest| !rest.is_empty()) {
        Some(rest) => format!("{sign}{whole}.{rest}"),
        None => format!("{sign}{whole}"),
    })
}

/// Minutes of clock time: `1:30`, `2h`, `1h 15m`, `45m`. A bare number means hours.
fn parse_clock(text: &str) -> Option<i64> {
    let text = text.to_lowercase();
    if let Some((hours, minutes)) = text.split_once(':') {
        let (hours, minutes) = (hours.trim().parse::<u32>().ok()?, minutes.trim());
        let minutes = minutes.parse::<u32>().ok().filter(|m| *m < 60 && minutes.len() == 2)?;
        return Some(i64::from(hours) * 60 + i64::from(minutes));
    }
    if let Ok(hours) = text.trim().replace(',', ".").parse::<f64>() {
        return (0.0..100_000.0).contains(&hours).then(|| (hours * 60.0).round() as i64);
    }
    // Days and weeks would be working time, which this is not.
    if text.contains(['d', 'w']) { None } else { parse_duration(&text) }
}

fn clock_text(minutes: i64) -> String {
    let sign = if minutes < 0 { "-" } else { "" };
    let minutes = minutes.unsigned_abs();
    format!("{sign}{}:{:02}", minutes / 60, minutes % 60)
}

/// Whether a new task can be put into this group right away.
pub fn can_add_to(key: &Key) -> bool {
    match key {
        Key::Status(_) | Key::Person(_) | Key::Folder(_) | Key::Importance(_) | Key::Empty => true,
        Key::When(when) => *when == When::Today,
        Key::Month(_) | Key::Minutes(_) | Key::Checkbox(_) | Key::Text(_) => false,
    }
}

/// A task with nothing but a title, in the group it was typed into.
pub fn new_task(
    title: &str,
    folder: Option<FolderId>,
    group: Option<&Key>,
    today: Date,
) -> NewTask {
    let mut task = NewTask {
        title: title.trim().to_owned(),
        folder,
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: Vec::new(),
        importance: Importance::Normal,
        description: String::new(),
    };
    match group {
        Some(Key::Status(id)) => task.status = Some(*id),
        Some(Key::Person(id)) => task.assignees.push(*id),
        Some(Key::Folder(id)) => task.folder = Some(*id),
        Some(Key::Importance(level)) => task.importance = *level,
        Some(Key::When(When::Today)) => {
            // One day of work; Wrike corrects it if today is a day off.
            task.schedule = Schedule::Planned {
                start: today.to_datetime(model::calendar::DAY_START),
                due: today.to_datetime(model::calendar::DAY_END),
                duration: MINUTES_PER_DAY,
                work_on_weekends: false,
            };
        }
        _ => {}
    }
    task
}
