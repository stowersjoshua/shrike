//! How tasks look to an agent: short, with names where people use names, and without what is empty.

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use model::dates_input::format_duration;
use model::fields_input::format_clock_time;
use model::{
    ContactId, FieldId, FieldValue, FolderId, Importance, Link, LinkKind, Property, StatusGroup,
    SyncState, Task, TaskId,
};
use serde_json::{Map, Value, json};

use super::Said;
use super::args::{Named, find, written};
use super::sight::Sight;

/// A part of a task that an agent can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Column {
    Status,
    Assignees,
    Start,
    Due,
    Duration,
    Importance,
    Folders,
    Parents,
    Author,
    Created,
    Updated,
    Completed,
    Type,
    Comments,
    Files,
    Links,
    Url,
    Fields,
    Field(FieldId),
}

/// By the names that agents use.
const COLUMNS: [(&str, Column); 18] = [
    ("status", Column::Status),
    ("assignees", Column::Assignees),
    ("start", Column::Start),
    ("due", Column::Due),
    ("duration", Column::Duration),
    ("importance", Column::Importance),
    ("folders", Column::Folders),
    ("parents", Column::Parents),
    ("author", Column::Author),
    ("created", Column::Created),
    ("updated", Column::Updated),
    ("completed", Column::Completed),
    ("type", Column::Type),
    ("comments", Column::Comments),
    ("files", Column::Files),
    ("links", Column::Links),
    ("url", Column::Url),
    ("fields", Column::Fields),
];

pub(super) const USUAL_COLUMNS: [Column; 7] = [
    Column::Status,
    Column::Assignees,
    Column::Start,
    Column::Due,
    Column::Importance,
    Column::Folders,
    Column::Parents,
];

/// All but the custom fields one by one.
pub(super) fn every_column() -> Vec<Column> {
    COLUMNS.into_iter().map(|(_, column)| column).collect()
}

pub(super) fn read_column(sight: &Sight, name: &str) -> Said<Column> {
    let known = COLUMNS.into_iter().find(|(known, _)| *known == name);
    let access = sight.access();
    match known {
        Some((_, Column::Fields)) if !access.fields => Err(hidden("custom fields")),
        Some((_, Column::Comments)) if !access.comments => Err(hidden("comments")),
        Some((_, Column::Files)) if !access.files => Err(hidden("files")),
        Some((_, column)) => Ok(column),
        None => read_field(sight, &json!(name)).map(Column::Field).map_err(|_| {
            let names: Vec<&str> = COLUMNS.iter().map(|(name, _)| *name).collect();
            let names = names.join(", ");
            format!("There is no column “{name}”. There are {names}, and each custom field.")
        }),
    }
}

pub(super) fn hidden(what: &str) -> String {
    format!("The user does not let you see {what}.")
}

pub(super) fn read_field(sight: &Sight, value: &Value) -> Said<FieldId> {
    if !sight.access().fields {
        return Err(hidden("custom fields"));
    }
    find("custom field", value, &sight.fields()).map(FieldId)
}

/// Something to sort or group by.
pub(super) fn read_property(sight: &Sight, name: &str) -> Said<Property> {
    Ok(match name {
        "title" => Property::Title,
        "status" => Property::Status,
        "assignees" => Property::Assignees,
        "start" => Property::Start,
        "due" => Property::Due,
        "duration" => Property::Duration,
        "importance" => Property::Importance,
        "folders" => Property::Folders,
        "author" => Property::Author,
        "created" => Property::Created,
        "updated" => Property::Updated,
        "completed" => Property::Completed,
        other => Property::Field(read_field(sight, &json!(other))?),
    })
}

/// Writes tasks, and remembers which folders were named.
pub(super) struct Writer<'a> {
    sight: &'a Sight,
    people: HashMap<i64, String>,
    fields: HashMap<i64, String>,
    /// Those that must be explained, because tasks only have their ids.
    folders: BTreeMap<i64, String>,
}

impl<'a> Writer<'a> {
    pub fn new(sight: &'a Sight) -> Self {
        Self {
            people: written(&sight.people()),
            fields: written(&sight.fields()),
            folders: BTreeMap::new(),
            sight,
        }
    }

    pub fn person(&self, id: ContactId) -> String {
        self.people.get(&id.0).cloned().unwrap_or_else(|| format!("Unknown person #{}", id.0))
    }

    pub fn status(&self, id: model::StatusId) -> &'a str {
        self.sight.catalog.statuses.get(&id).map_or("Unknown status", |status| &status.name)
    }

    pub fn time(&self, at: Timestamp) -> String {
        let zone = self.sight.now.time_zone().clone();
        at.to_zoned_datetime(zone).strftime("%Y-%m-%dT%H:%M").to_string()
    }

    pub fn field_name(&self, id: FieldId) -> String {
        self.fields.get(&id.0).cloned().unwrap_or_else(|| format!("#{}", id.0))
    }

    /// Remembers the folders for [`folders`](Self::folders).
    pub fn in_folders(&mut self, folders: &[FolderId]) -> Vec<i64> {
        let seen = folders.iter().filter(|id| self.sight.sees_folder(**id));
        let seen: Vec<i64> = seen.map(|id| id.0).collect();
        for id in &seen {
            self.folders.entry(*id).or_insert_with(|| self.sight.path(FolderId(*id)));
        }
        seen
    }

    /// Where the folders are that were named so far.
    pub fn folders(self) -> Value {
        json!(self.folders)
    }

    pub fn value(&self, value: &FieldValue) -> Value {
        match value {
            FieldValue::Text(text) | FieldValue::Choice(text) => json!(text),
            FieldValue::Number(text) => {
                serde_json::from_str::<serde_json::Number>(text).map_or(json!(text), Value::Number)
            }
            FieldValue::Date(date) => json!(date.to_string()),
            FieldValue::Duration(minutes) => json!(format_clock_time(*minutes)),
            FieldValue::Checkbox(is_set) => json!(is_set),
            FieldValue::Choices(choices) => json!(choices),
            FieldValue::Contacts(people) => {
                json!(people.iter().map(|id| self.person(*id)).collect::<Vec<_>>())
            }
            FieldValue::Raw(text) => json!({ "unreadable": text }),
        }
    }

    /// `links` are those of any tasks.
    pub fn task(&mut self, task: &Task, columns: &[Column], links: &[Link]) -> Value {
        let mut row = Map::new();
        row.insert("id".to_owned(), json!(task.id.0));
        row.insert("title".to_owned(), json!(task.title));
        for column in columns {
            let (name, value) = self.cell(task, *column, links);
            if !is_empty(&value) {
                row.insert(name, value);
            }
        }
        if task.schedule.is_milestone() && columns.contains(&Column::Due) {
            row.insert("milestone".to_owned(), json!(true));
        }
        match task.sync {
            SyncState::Synced => {}
            SyncState::Pending => drop(row.insert("not_sent_yet".to_owned(), json!(true))),
            SyncState::NeedsAttention => drop(row.insert("has_problem".to_owned(), json!(true))),
        }
        Value::Object(row)
    }

    fn cell(&mut self, task: &Task, column: Column, links: &[Link]) -> (String, Value) {
        let access = self.sight.access();
        let value = match column {
            Column::Status => json!(self.status(task.status)),
            Column::Assignees => {
                json!(task.assignees.iter().map(|id| self.person(*id)).collect::<Vec<_>>())
            }
            Column::Start => json!(task.schedule.start().map(|day| day.to_string())),
            Column::Due => json!(task.schedule.due().map(|day| day.to_string())),
            Column::Duration => json!(task.schedule.duration().map(format_duration)),
            Column::Importance => match task.importance {
                // As good as every task has this.
                Importance::Normal => Value::Null,
                other => json!(importance(other)),
            },
            Column::Folders => json!(self.in_folders(&task.folders)),
            Column::Parents => {
                let seen = task.parents.iter().filter(|id| self.sight.sees_task(**id));
                json!(seen.map(|id| id.0).collect::<Vec<_>>())
            }
            Column::Author => json!(task.author.map(|id| self.person(id))),
            Column::Created => json!(self.time(task.created)),
            Column::Updated => json!(self.time(task.updated)),
            Column::Completed => json!(task.completed.map(|at| self.time(at))),
            Column::Type => {
                let kind = task.item_type.and_then(|id| self.sight.catalog.item_types.get(&id));
                json!(kind.map(|kind| &kind.title))
            }
            Column::Comments => json!(access.comments.then_some(task.comment_count)),
            Column::Files => json!(access.files.then_some(task.attachment_count)),
            Column::Links => self.links(task.id, links),
            Column::Url => json!(task.permalink),
            Column::Fields => self.all_fields(task),
            Column::Field(id) => {
                let value = task.fields.get(&id).filter(|_| access.fields);
                let value = value.map_or(Value::Null, |value| self.value(value));
                return (self.field_name(id), value);
            }
        };
        let name = COLUMNS.iter().find(|(_, known)| *known == column).map_or("", |(name, _)| name);
        (name.to_owned(), value)
    }

    fn all_fields(&self, task: &Task) -> Value {
        if !self.sight.access().fields {
            return Value::Null;
        }
        let fields = task.fields.iter();
        let fields = fields.map(|(id, value)| (self.field_name(*id), self.value(value)));
        Value::Object(fields.collect())
    }

    fn links(&self, task: TaskId, links: &[Link]) -> Value {
        let seen = || links.iter().filter(|link| self.sight.sees_link(link));
        let before: Vec<i64> =
            seen().filter(|link| link.successor == task).map(|link| link.predecessor.0).collect();
        let after: Vec<i64> =
            seen().filter(|link| link.predecessor == task).map(|link| link.successor.0).collect();
        let mut both = Map::new();
        for (name, tasks) in [("waits_for", before), ("holds_up", after)] {
            if !tasks.is_empty() {
                both.insert(name.to_owned(), json!(tasks));
            }
        }
        Value::Object(both)
    }
}

/// Whether to leave it out. "No" and zero say something, so they stay.
pub(super) fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(list) => list.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::String(text) => text.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// An object without what is empty.
pub(super) fn compact(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.into_iter().filter(|(_, value)| !is_empty(value)).collect())
        }
        other => other,
    }
}

pub(super) const IMPORTANCE: [(&str, Importance); 3] =
    [("low", Importance::Low), ("normal", Importance::Normal), ("high", Importance::High)];

fn importance(wanted: Importance) -> &'static str {
    word(&IMPORTANCE, wanted)
}

pub(super) const GROUPS: [(&str, StatusGroup); 4] = [
    ("active", StatusGroup::Active),
    ("completed", StatusGroup::Completed),
    ("deferred", StatusGroup::Deferred),
    ("canceled", StatusGroup::Canceled),
];

pub(super) const LINK_KINDS: [(&str, LinkKind); 4] = [
    ("finish_to_start", LinkKind::FinishToStart),
    ("start_to_start", LinkKind::StartToStart),
    ("finish_to_finish", LinkKind::FinishToFinish),
    ("start_to_finish", LinkKind::StartToFinish),
];

pub(super) fn word<T: PartialEq>(words: &[(&'static str, T)], wanted: T) -> &'static str {
    words.iter().find(|(_, value)| *value == wanted).map_or("", |(word, _)| word)
}

/// The value for a word of such a list.
pub(super) fn read_word<T: Copy>(what: &str, text: &str, words: &[(&'static str, T)]) -> Said<T> {
    let found = words.iter().find(|(word, _)| word.eq_ignore_ascii_case(text.trim()));
    found.map(|(_, value)| *value).ok_or_else(|| {
        let words: Vec<&str> = words.iter().map(|(word, _)| *word).collect();
        format!("{what} cannot be “{text}”. It is one of {}.", words.join(", "))
    })
}

/// The path of a folder, its name or its id.
pub(super) fn read_folder(sight: &Sight, value: &Value) -> Said<FolderId> {
    let named = sight.folders();
    if let Some(path) = value.as_str().filter(|text| text.contains(" / ")) {
        let paths: Vec<(i64, String)> =
            named.iter().map(|folder| (folder.id, sight.path(FolderId(folder.id)))).collect();
        let paths: Vec<Named<'_>> =
            paths.iter().map(|(id, path)| Named { id: *id, name: path }).collect();
        // A name can have a slash too.
        if let Ok(id) = find("folder", &json!(path), &paths) {
            return Ok(FolderId(id));
        }
    }
    find("folder", value, &named).map(FolderId)
}
