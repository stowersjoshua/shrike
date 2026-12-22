//! Pickers that change the selected tasks, for the single-letter keys of every view.

use std::cell::RefCell;

use model::{
    Catalog, ContactId, Edit, EditBatch, Importance, Property, StatusId, Task, WorkflowId,
};
use ui_kit::change::{self, current, schedules};
use ui_kit::{
    Pick, ViewContext, date_picker, format, importance_picker, importance_text, person_picker,
    status_picker,
};
use ui_table::Members;

/// What a picker changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Status,
    Assignees,
    Start,
    Due,
    Importance,
    Folders,
}

impl Field {
    /// What it is called in the model, which decides where its picker opens.
    pub fn property(self) -> Property {
        match self {
            Self::Status => Property::Status,
            Self::Assignees => Property::Assignees,
            Self::Start => Property::Start,
            Self::Due => Property::Due,
            Self::Importance => Property::Importance,
            Self::Folders => Property::Folders,
        }
    }
}

/// A picker that shows what the tasks have in common and changes all of them, as they are when
/// something is picked: a colleague may have changed them since it opened.
pub fn picker(field: Field, tasks: Vec<Task>, context: &ViewContext) -> gtk::Popover {
    let catalog = context.data.catalog();
    let (edits, data) = (context.edits.clone(), context.data.clone());
    match field {
        Field::Status => {
            let mut workflows: Vec<WorkflowId> = tasks
                .iter()
                .filter_map(|task| Some(catalog.statuses.get(&task.status)?.workflow))
                .collect();
            workflows.sort_unstable();
            workflows.dedup();
            let now = common(&tasks, |task| vec![task.status]);
            let known = catalog.clone();
            status_picker(&catalog, &workflows, now, Pick::One, move |picked| {
                if let Some(status) = picked.first() {
                    let (done, changes) = set_status(&current(&tasks, &data), *status, &known);
                    submit(&edits, done, changes);
                }
            })
        }
        Field::Importance => {
            let now = common(&tasks, |task| vec![task.importance]);
            importance_picker(now, Pick::One, move |picked| {
                if let Some(importance) = picked.first() {
                    let (done, changes) = set_importance(&current(&tasks, &data), *importance);
                    submit(&edits, done, changes);
                }
            })
        }
        Field::Assignees => {
            let now = common(&tasks, |task| task.assignees.clone());
            let members = RefCell::new(Members::people(&tasks, &now));
            person_picker(&catalog, now, Pick::Many, move |picked: &[ContactId]| {
                submit(&edits, "Assignees changed".into(), members.borrow_mut().pick(picked));
            })
        }
        Field::Folders => {
            let now = common(&tasks, |task| task.folders.clone());
            let members = RefCell::new(Members::folders(&tasks, &now));
            ui_table::folder_picker(&catalog, now, move |picked| {
                submit(&edits, "Location changed".into(), members.borrow_mut().pick(picked));
                members.borrow().is_waiting(picked)
            })
        }
        Field::Start | Field::Due => {
            let start = field == Field::Start;
            let date = |task: &Task| {
                if start { task.schedule.start() } else { task.schedule.due() }
            };
            let first = tasks.first().and_then(date);
            let same = first.filter(|_| tasks.iter().all(|task| date(task) == first));
            let clear = tasks.iter().any(|task| date(task).is_some());
            let today = data.clock().today();
            date_picker(context.data.clock(), same, clear, move |picked| {
                let what = if start { "Start date" } else { "Due date" };
                let done = match picked {
                    Some(date) => format!("{what} set to {}", format::short_date(date, today)),
                    None => format!("{what} removed"),
                };
                let change = schedules(&done, &current(&tasks, &data), |schedule| {
                    if start {
                        catalog.calendar.set_start(schedule, picked)
                    } else {
                        catalog.calendar.set_due(schedule, picked)
                    }
                });
                change::submit(&edits, change);
            })
        }
    }
}

/// Says how many tasks changed, if it is more than one.
fn submit(edits: &ui_kit::Edits, done: String, changes: Vec<Edit>) {
    let mut tasks: Vec<_> = changes.iter().filter_map(Edit::task).collect();
    tasks.sort_unstable();
    tasks.dedup();
    if tasks.is_empty() {
        return;
    }
    let done = match tasks.len() {
        1 => done,
        n => format!("{done} for {}", format::count(n, "task")),
    };
    edits.submit(done.clone(), EditBatch { label: done, edits: changes });
}

/// Tasks of another workflow do not have the status and stay as they are.
fn set_status(tasks: &[Task], to: StatusId, catalog: &Catalog) -> (String, Vec<Edit>) {
    let workflow = |id: StatusId| catalog.statuses.get(&id).map(|status| status.workflow);
    let changes = tasks
        .iter()
        .filter(|task| task.status != to && workflow(task.status) == workflow(to))
        .map(|task| Edit::SetStatus(task.id, to))
        .collect();
    let name = catalog.statuses.get(&to).map_or("another status", |status| &status.name);
    (format!("Status set to {name}"), changes)
}

fn set_importance(tasks: &[Task], to: Importance) -> (String, Vec<Edit>) {
    let changes = tasks
        .iter()
        .filter(|task| task.importance != to)
        .map(|task| Edit::SetImportance(task.id, to))
        .collect();
    (format!("Importance set to {}", importance_text(to)), changes)
}

/// The values that every task has.
fn common<T: PartialEq>(tasks: &[Task], values: impl Fn(&Task) -> Vec<T>) -> Vec<T> {
    let mut tasks = tasks.iter();
    let mut found = tasks.next().map(&values).unwrap_or_default();
    for task in tasks {
        let values = values(task);
        found.retain(|value| values.contains(value));
    }
    found
}
