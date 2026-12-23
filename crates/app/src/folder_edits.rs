//! What it takes to move tasks into a new folder.

use std::collections::HashSet;

use model::{Catalog, Edit, EditBatch, FolderId, NewFolder, Task, TaskId};
use ui_kit::change::Change;
use ui_kit::format;

/// Creates the folder and moves the tasks into it, as one action. They leave every folder at or
/// below `from`, and stay in others, which are other people's places for the same work.
///
/// A task can be seen in a folder only because its parent is there. If the parent moves as well,
/// it takes such a task along. `find` knows the tasks above the ones that move.
pub fn collect(
    folder: NewFolder,
    from: FolderId,
    tasks: &[Task],
    catalog: &Catalog,
    find: impl Fn(TaskId) -> Option<Task>,
) -> Change {
    let title = folder.title.trim().to_owned();
    let new = FolderId::in_batch(0);
    let below: HashSet<FolderId> = catalog.folders_under(from).into_iter().collect();
    let moved: HashSet<TaskId> = tasks.iter().map(|task| task.id).collect();
    let mut edits = vec![Edit::CreateFolder(folder)];
    for task in tasks {
        let leaves: Vec<_> = task.folders.iter().filter(|id| below.contains(id)).collect();
        if leaves.is_empty() && is_below(task, &moved, &find) {
            continue;
        }
        edits.push(Edit::AddFolder(task.id, new));
        edits.extend(leaves.into_iter().map(|old| Edit::RemoveFolder(task.id, *old)));
    }
    let what = match tasks {
        [task] => format!("“{}”", task.title),
        many => format::count(many.len(), "task"),
    };
    let is_move = edits.iter().any(|edit| matches!(edit, Edit::RemoveFolder(..)));
    let done = if is_move { "Moved" } else { "Added" };
    let done = format!("{done} {what} to “{title}”");
    Change { batch: EditBatch { label: done.clone(), edits }, done }
}

/// Whether a parent, or one above it, is among `others`.
fn is_below(task: &Task, others: &HashSet<TaskId>, find: impl Fn(TaskId) -> Option<Task>) -> bool {
    let mut seen = HashSet::from([task.id]);
    let mut above = task.parents.clone();
    while let Some(id) = above.pop() {
        if !seen.insert(id) {
            continue;
        }
        if others.contains(&id) {
            return true;
        }
        above.extend(find(id).into_iter().flat_map(|parent| parent.parents));
    }
    false
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use demo::known::{folders, tasks};
    use demo::{Clock, DataSet};

    use super::*;

    fn collected(from: FolderId, ids: &[TaskId]) -> (Vec<Edit>, String) {
        let data = DataSet::new(&Clock::fixed());
        let find = |id| data.record(id).map(|record| record.task.clone());
        let chosen: Vec<_> = ids.iter().filter_map(|id| find(*id)).collect();
        assert_eq!(chosen.len(), ids.len(), "a task is not in the data set");
        let new = NewFolder { title: " Sea trials ".to_owned(), parent: from };
        let change = collect(new, from, &chosen, &data.catalog, find);
        assert!(matches!(change.batch.edits[0], Edit::CreateFolder(_)));
        (change.batch.edits[1..].to_vec(), change.done)
    }

    fn into_new(task: TaskId) -> Edit {
        Edit::AddFolder(task, FolderId::in_batch(0))
    }

    #[test]
    fn cap_folders__collect_takes_subtasks_along_with_their_parent() {
        // The last is two levels below the first.
        let ids = [tasks::NAVIGATION, tasks::HARBOR_TRIAL, tasks::DEPTH_FILTER];
        let (edits, done) = collected(folders::HARBOR_DRONE, &ids);
        assert_eq!(
            edits,
            [
                into_new(tasks::NAVIGATION),
                Edit::RemoveFolder(tasks::NAVIGATION, folders::HARBOR_DRONE),
            ]
        );
        assert_eq!(done, "Moved 3 tasks to “Sea trials”");
    }

    #[test]
    fn cap_folders__collect_leaves_places_elsewhere_alone() {
        let (edits, _) = collected(folders::PROGRAMS, &[tasks::SHORELINE_DRIFT]);
        assert_eq!(
            edits,
            [
                into_new(tasks::SHORELINE_DRIFT),
                Edit::RemoveFolder(tasks::SHORELINE_DRIFT, folders::HARBOR_DRONE),
            ]
        );
    }

    #[test]
    fn cap_folders__collect_says_added_if_a_task_leaves_no_folder() {
        let (edits, done) = collected(folders::PERSONAL, &[tasks::PILOT_REVIEW]);
        assert_eq!(edits, [into_new(tasks::PILOT_REVIEW)]);
        assert_eq!(done, "Added “Pilot readiness review” to “Sea trials”");
    }
}
