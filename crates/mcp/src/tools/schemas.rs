//! What the arguments of the tools look like, as JSON Schema.

use serde_json::{Map, Value, json};

use crate::access::{Access, Kind, Rule};

pub(super) const ID: fn(&str) -> Value = |about| json!({ "type": "integer", "description": about });
pub(super) const TEXT: fn(&str) -> Value =
    |about| json!({ "type": "string", "description": about });
pub(super) const FLAG: fn(&str) -> Value =
    |about| json!({ "type": "boolean", "description": about });
/// By name or by id.
pub(super) const NAME: fn(&str) -> Value =
    |about| json!({ "type": ["string", "integer"], "description": about });

pub(super) fn texts(about: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": about })
}

pub(super) fn names(about: &str) -> Value {
    json!({ "type": "array", "items": { "type": ["string", "integer"] }, "description": about })
}

pub(super) fn ids(about: &str) -> Value {
    json!({ "type": "array", "items": { "type": "integer" }, "description": about })
}

pub(super) fn words(about: &str, words: &[&str]) -> Value {
    json!({ "type": "string", "enum": words, "description": about })
}

pub(super) fn count(about: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": about })
}

pub(super) fn object(parts: Vec<(&str, Value)>, needed: &[&str]) -> Value {
    let parts: Map<String, Value> =
        parts.into_iter().map(|(name, value)| (name.to_owned(), value)).collect();
    let mut object =
        json!({ "type": "object", "properties": parts, "additionalProperties": false });
    if !needed.is_empty() {
        object["required"] = json!(needed);
    }
    object
}

pub(super) fn list_of(item: Value, about: &str) -> Value {
    json!({ "type": "array", "items": item, "minItems": 1, "maxItems": 100, "description": about })
}

/// For the tools in [`super::catalog::LOOK_BACK`].
pub(super) fn snapshot_part() -> (&'static str, Value) {
    ("snapshot", ID("Look into this snapshot and not at the current data."))
}

pub(super) const NOTHING: fn(&Access) -> Value = |_| object(vec![], &[]);

pub(super) fn may(access: &Access, kind: Kind) -> bool {
    access.rule(kind) != Rule::Never
}

pub(super) fn mention_part(access: &Access) -> Option<(&'static str, Value)> {
    may(access, Kind::Mentions)
        .then(|| ("mention", names("People to notify. They are named at the beginning.")))
}

pub(super) fn query_schema(access: &Access) -> Value {
    let day = "A day such as 2027-01-31, or fri, or +3d.";
    let range = |what: &str| {
        json!({
            "description": format!(
                "{what}: overdue, today, this_week, next_week or this_month, or from and to, \
                 both included."
            ),
            "type": ["string", "object"],
            "properties": { "from": TEXT(day), "to": TEXT(day) },
            "additionalProperties": false,
        })
    };
    let columns = "What to show of each task: status, assignees, start, due, duration, \
                   importance, folders, parents, author, created, updated, completed, type, \
                   comments, files, links, url, fields for all custom fields, or the name of \
                   one. Id and title are always there.";
    let mut parts = vec![
        ("folder", NAME("In this folder, project or space and below it, such as Space / Folder.")),
        ("text", TEXT("Every word is in the title. To look into descriptions, use search.")),
        ("status", names("One of these statuses.")),
        ("status_group", texts("One of active, completed, deferred, canceled.")),
        ("assignee", names("One of these people. me is the user, nobody means unassigned.")),
        ("author", names("Created by one of these people.")),
        ("importance", texts("One of low, normal, high.")),
        ("start", range("When it starts")),
        ("due", range("When it is due")),
        ("created", range("When it was created")),
        ("updated", range("When it was last changed")),
        ("completed", range("When it was completed")),
        ("parent", ID("Directly below this task.")),
        ("is_subtask", FLAG("Whether it is below another task.")),
        ("milestone", FLAG("Whether it is a milestone.")),
        ("with", texts("Has a value here: assignees, start, due, or the name of a custom field.")),
        ("without", texts("Has no value here.")),
        (
            "sort",
            TEXT(
                "What to sort by, with a minus for descending, such as -due. Without a minus, \
                 high importance and ticked boxes come first.",
            ),
        ),
        ("columns", texts(columns)),
        ("group_by", TEXT("Count the tasks for each value of this instead of listing them.")),
        ("limit", count("Usually 50, at most 500.")),
        ("offset", count("Skip this many. next_offset in an answer is where to go on.")),
        snapshot_part(),
    ];
    if access.fields {
        parts.push((
            "fields",
            json!({
                "type": "object",
                "description": "Conditions for custom fields, by name. A value, a list of \
                                values, null for none, or an object with any of is, contains, \
                                at_least, at_most, from, to and empty. Durations look like 1:30.",
            }),
        ));
        parts.push(("sum", names("Add up these custom fields, for all or for each group.")));
    }
    object(parts, &[])
}

pub(super) fn date_parts() -> Vec<(&'static str, Value)> {
    vec![
        ("start", TEXT("Such as 2027-01-31. Days off move to the next working day.")),
        ("due", TEXT("Such as 2027-01-31.")),
        ("duration", TEXT("Working time such as 3d or 4h. Give two of the three.")),
        ("milestone", TEXT("Make it a milestone on this day.")),
        ("work_on_weekends", FLAG("Whether weekends count as working days.")),
    ]
}

const DESCRIPTION: &str = "Plain text, or HTML with p, br, b, i, u, s, a, h1 to h6, ul, ol, li, \
                           table, tr, td, blockquote, pre and code.";

pub(super) fn create_schema(_: &Access) -> Value {
    let mut parts = vec![
        ("title", TEXT("Its title.")),
        ("folder", NAME("The folder, project or space.")),
        ("parent", ID("Id of the task that it is a subtask of.")),
        ("status", NAME("Without it, the first of the workflow.")),
        ("assignees", names("People. me is the user.")),
        ("importance", words("Usually normal.", &["low", "normal", "high"])),
        ("description", TEXT(DESCRIPTION)),
        ("place", place_part()),
    ];
    parts.extend(date_parts());
    let task = object(parts, &["title"]);
    object(vec![("tasks", list_of(task, "The new tasks."))], &["tasks"])
}

pub(super) fn place_part() -> Value {
    let mut place =
        object(vec![("above", ID("Id of a task.")), ("below", ID("Id of a task."))], &[]);
    place["description"] =
        json!("Where it is in the manual order: directly above or below another.");
    place
}

/// Only what this agent may change at all, so that it does not try the rest.
pub(super) fn update_schema(access: &Access) -> Value {
    let mut parts = vec![("id", ID("Id of the task."))];
    if may(access, Kind::Text) {
        parts.push(("title", TEXT("Its new title.")));
        if access.descriptions {
            parts.extend([
                ("description", TEXT(DESCRIPTION)),
                (
                    "description_version",
                    TEXT(
                        "The description_version that get_tasks gave in the format html, with \
                         the text that you changed. Needed if there is a description already.",
                    ),
                ),
                ("append_to_description", TEXT("Adds this at the end and leaves the rest.")),
            ]);
        }
    }
    if may(access, Kind::Status) {
        parts.push(("status", NAME("A status of its workflow.")));
    }
    if may(access, Kind::Dates) {
        parts.extend(date_parts());
        parts.push(("unschedule", FLAG("Remove its dates.")));
    }
    if may(access, Kind::People) {
        parts.push(("assign", names("People to add. me is the user.")));
        parts.push(("unassign", names("People to remove.")));
    }
    if may(access, Kind::Fields) {
        parts.push(("importance", words("Its importance.", &["low", "normal", "high"])));
        if access.fields {
            parts.push((
                "fields",
                json!({
                    "type": "object",
                    "description": "New values of custom fields, by name. null clears one. A list \
                                    replaces the whole list. Durations look like 1:30.",
                }),
            ));
        }
    }
    if may(access, Kind::Places) {
        parts.extend([
            ("add_to_folders", names("Folders to put it into as well.")),
            ("remove_from_folders", names("Folders to take it out of.")),
            ("add_parents", ids("Make it a subtask of these tasks as well.")),
            ("remove_parents", ids("Make it no longer a subtask of these.")),
            ("place", place_part()),
        ]);
    }
    let task = object(parts, &["id"]);
    object(vec![("tasks", list_of(task, "The tasks, each with what changes."))], &["tasks"])
}

const PARTS: &str = "title, status, dates, importance, assignees, fields, folders, parents, \
                     description and links";

pub(super) fn compare_schema(_: &Access) -> Value {
    object(
        vec![
            ("snapshot", ID("Its number, from list_snapshots.")),
            ("ids", ids("Only these tasks.")),
            ("folder", NAME("Only what was or is in this folder, and below it.")),
            ("only", texts("Only these: changed, added, deleted, or gone.")),
            ("limit", count("Usually 50, at most 500.")),
            ("offset", count("Skip this many. next_offset in an answer is where to go on.")),
        ],
        &["snapshot"],
    )
}

pub(super) fn put_back_schema(_: &Access) -> Value {
    let parts = format!("Only these parts of tasks: {PARTS}. All that you may change without it.");
    object(
        vec![
            ("snapshot", ID("Its number, from list_snapshots.")),
            ("ids", ids("Ids of tasks.")),
            ("folders", ids("Ids of folders, to restore them or to give them their old names.")),
            ("parts", texts(&parts)),
            (
                "description_versions",
                json!({
                    "type": "object",
                    "description": "For tasks whose description is to be replaced: by the id of \
                                    the task, the description_version of how it is now, from \
                                    compare_snapshot or get_tasks. The others stay.",
                    "additionalProperties": { "type": "string" },
                }),
            ),
        ],
        &["snapshot"],
    )
}

pub(super) fn links_schema(_: &Access) -> Value {
    let kind = || {
        words(
            "Which ends belong together. Usually finish_to_start.",
            &["finish_to_start", "start_to_start", "finish_to_finish", "start_to_finish"],
        )
    };
    let lag = || TEXT("Working time between them, such as 2d, or -1d for an overlap.");
    let task = || ID("Id of one of the two tasks.");
    let link = || ID("Id of the link.");
    let add = object(
        vec![
            ("first", ID("Id of the task that comes first.")),
            ("then", ID("Id of the task that waits for it.")),
            ("kind", kind()),
            ("lag", lag()),
        ],
        &["first", "then"],
    );
    let change = object(
        vec![("task", task()), ("link", link()), ("kind", kind()), ("lag", lag())],
        &["task", "link"],
    );
    let remove = object(vec![("task", task()), ("link", link())], &["task", "link"]);
    object(
        vec![
            ("add", list_of(add, "New links.")),
            ("change", list_of(change, "Links to change.")),
            ("remove", list_of(remove, "Links to remove.")),
        ],
        &[],
    )
}
