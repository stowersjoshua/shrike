//! Pickers that change the selected tasks, for the single-letter keys of every view.

use std::cell::RefCell;

use model::{
    Catalog, ContactId, Edit, EditBatch, FolderId, Importance, Property, StatusId, Task, TaskId,
    WorkflowId,
};
use ui_kit::{
    Pick, Toasts, ViewContext, date_picker, folder_picker, format, importance_picker,
    importance_text, person_picker, status_picker,
};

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

/// A picker that shows what the tasks have in common and changes all of them.
pub fn picker(
    field: Field,
    tasks: Vec<Task>,
    context: &ViewContext,
    toasts: &Toasts,
) -> gtk::Popover {
    let catalog = context.data.catalog();
    let edits = context.edits.clone();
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
                    let (done, changes) = set_status(&tasks, *status, &known);
                    submit(&edits, done, changes);
                }
            })
        }
        Field::Importance => {
            let now = common(&tasks, |task| vec![task.importance]);
            importance_picker(now, Pick::One, move |picked| {
                if let Some(importance) = picked.first() {
                    let (done, changes) = set_importance(&tasks, *importance);
                    submit(&edits, done, changes);
                }
            })
        }
        Field::Assignees => {
            let now = common(&tasks, |task| task.assignees.clone());
            let members = RefCell::new(Members::new(
                tasks.iter().map(|task| (task.id, task.assignees.clone())).collect(),
                &now,
            ));
            person_picker(&catalog, now, Pick::Many, move |picked: &[ContactId]| {
                let changes =
                    members.borrow_mut().pick(picked, Edit::AddAssignee, Edit::RemoveAssignee);
                submit(&edits, "Assignees changed".into(), changes);
            })
        }
        Field::Folders => {
            let now = common(&tasks, |task| task.folders.clone());
            let mut members = Members::new(
                tasks.iter().map(|task| (task.id, task.folders.clone())).collect(),
                &now,
            );
            // A subtask can live in its parent only; any other task needs a folder.
            members.needs_one =
                tasks.iter().filter(|task| task.parents.is_empty()).map(|task| task.id).collect();
            let members = RefCell::new(members);
            let toasts = toasts.clone();
            folder_picker(&catalog, now, Pick::Many, move |picked: &[FolderId]| {
                let changes =
                    members.borrow_mut().pick(picked, Edit::AddFolder, Edit::RemoveFolder);
                if members.borrow().is_waiting(picked) {
                    toasts.info("A task needs a folder. Choose the new one as well");
                }
                submit(&edits, "Location changed".into(), changes);
            })
        }
        Field::Start | Field::Due => {
            let start = field == Field::Start;
            let date = |task: &Task| {
                if start { task.schedule.start() } else { task.schedule.due() }
            };
            let first = tasks.first().and_then(date);
            let same = first.filter(|_| tasks.iter().all(|task| date(task) == first));
            let today = context.data.clock().today();
            date_picker(context.data.clock(), same, same.is_some(), move |picked| {
                let changes = tasks
                    .iter()
                    .filter_map(|task| {
                        let schedule = if start {
                            catalog.calendar.set_start(task.schedule, picked)
                        } else {
                            catalog.calendar.set_due(task.schedule, picked)
                        };
                        (schedule != task.schedule).then_some(Edit::SetSchedule(task.id, schedule))
                    })
                    .collect();
                let what = if start { "Start date" } else { "Due date" };
                let done = match picked {
                    Some(date) => format!("{what} set to {}", format::short_date(date, today)),
                    None => format!("{what} removed"),
                };
                submit(&edits, done, changes);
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
    (format!("Importance set to {}", importance_text(to).to_lowercase()), changes)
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

/// People or folders of several tasks while a picker is open.
///
/// It keeps its own copy, because the tasks on screen follow an edit a moment later than the next
/// click can come.
#[derive(Debug)]
struct Members<T> {
    held: Vec<(TaskId, Vec<T>)>,
    /// What the picker decides about. Anything else is held by only some tasks and left alone.
    decided: Vec<T>,
    /// Tasks that must not lose their last value. Its removal waits until another is chosen.
    needs_one: Vec<TaskId>,
}

impl<T: Copy + PartialEq> Members<T> {
    fn new(held: Vec<(TaskId, Vec<T>)>, common: &[T]) -> Self {
        Self { held, decided: common.to_vec(), needs_one: Vec::new() }
    }

    /// Whether a task keeps a value that was unpicked, because it has no other.
    fn is_waiting(&self, picked: &[T]) -> bool {
        self.held.iter().any(|(task, held)| {
            self.needs_one.contains(task)
                && !held.is_empty()
                && held.iter().all(|value| self.decided.contains(value) && !picked.contains(value))
        })
    }

    fn pick(
        &mut self,
        picked: &[T],
        add: impl Fn(TaskId, T) -> Edit,
        remove: impl Fn(TaskId, T) -> Edit,
    ) -> Vec<Edit> {
        for value in picked {
            if !self.decided.contains(value) {
                self.decided.push(*value);
            }
        }
        let mut edits = Vec::new();
        for (task, held) in &mut self.held {
            let mut wanted: Vec<T> = held
                .iter()
                .copied()
                .filter(|value| picked.contains(value) || !self.decided.contains(value))
                .collect();
            wanted.extend(picked.iter().copied().filter(|value| !held.contains(value)));
            if wanted.is_empty() && self.needs_one.contains(task) {
                continue;
            }
            // Added first, so that the task is never without any.
            edits.extend(wanted.iter().filter(|v| !held.contains(v)).map(|v| add(*task, *v)));
            edits.extend(held.iter().filter(|v| !wanted.contains(v)).map(|v| remove(*task, *v)));
            *held = wanted;
        }
        edits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: TaskId = TaskId(1);
    const B: TaskId = TaskId(2);

    fn people(held: Vec<(TaskId, Vec<i64>)>, common: &[i64]) -> Members<ContactId> {
        let held = held
            .into_iter()
            .map(|(task, ids)| (task, ids.into_iter().map(ContactId).collect()))
            .collect();
        Members::new(held, &common.iter().copied().map(ContactId).collect::<Vec<_>>())
    }

    fn pick(members: &mut Members<ContactId>, ids: &[i64]) -> Vec<Edit> {
        let ids: Vec<_> = ids.iter().copied().map(ContactId).collect();
        members.pick(&ids, Edit::AddAssignee, Edit::RemoveAssignee)
    }

    #[test]
    fn picking_changes_only_what_differs() {
        let mut members = people(vec![(A, vec![1]), (B, vec![1, 2])], &[1]);
        assert_eq!(pick(&mut members, &[1, 2]), [Edit::AddAssignee(A, ContactId(2))]);
        assert_eq!(
            pick(&mut members, &[1]),
            [Edit::RemoveAssignee(A, ContactId(2)), Edit::RemoveAssignee(B, ContactId(2))]
        );
    }

    #[test]
    fn someone_on_one_task_only_stays_there() {
        let mut members = people(vec![(A, vec![1]), (B, vec![1, 2])], &[1]);
        assert_eq!(
            pick(&mut members, &[]),
            [Edit::RemoveAssignee(A, ContactId(1)), Edit::RemoveAssignee(B, ContactId(1))]
        );
        assert_eq!(members.held[1].1, [ContactId(2)]);
    }

    #[test]
    fn the_last_folder_goes_once_another_is_chosen() {
        let mut members = Members::new(vec![(A, vec![FolderId(1)])], &[FolderId(1)]);
        members.needs_one = vec![A];
        assert_eq!(members.pick(&[], Edit::AddFolder, Edit::RemoveFolder), []);
        assert!(members.is_waiting(&[]));
        assert_eq!(
            members.pick(&[FolderId(2)], Edit::AddFolder, Edit::RemoveFolder),
            [Edit::AddFolder(A, FolderId(2)), Edit::RemoveFolder(A, FolderId(1))]
        );
    }
}
