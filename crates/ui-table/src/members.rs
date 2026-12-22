//! People or folders of some tasks, while a picker for several values is open.

use model::{ContactId, Edit, FolderId, Task, TaskId};

/// What a picker says when a task would be left without a folder.
pub const NEEDS_FOLDER: &str = "A task needs a folder. Choose the new one as well";

/// Turns what is picked into edits for each task.
///
/// It keeps its own copy, because the tasks on screen follow an edit a moment later than the next
/// click can come.
#[derive(Debug)]
pub struct Members<T> {
    held: Vec<(TaskId, Vec<T>)>,
    /// What was picked last. At first what the tasks have in common.
    picked: Vec<T>,
    /// What the picker decides about. Anything else is held by only some tasks and left alone.
    decided: Vec<T>,
    /// Tasks that must not lose their last value. Its removal waits until another is chosen.
    needs_one: Vec<TaskId>,
    edits: fn(TaskId, T) -> (Edit, Edit),
}

impl Members<ContactId> {
    /// `shown` is what the picker had ticked when it opened.
    pub fn people(tasks: &[Task], shown: &[ContactId]) -> Self {
        let held = tasks.iter().map(|task| (task.id, task.assignees.clone())).collect();
        let edits = |task, id| (Edit::AddAssignee(task, id), Edit::RemoveAssignee(task, id));
        Self::new(held, shown, Vec::new(), edits)
    }
}

impl Members<FolderId> {
    /// `shown` is what the picker had ticked when it opened.
    pub fn folders(tasks: &[Task], shown: &[FolderId]) -> Self {
        let held = tasks.iter().map(|task| (task.id, task.folders.clone())).collect();
        // A subtask can live in its parent only; any other task needs a folder.
        let top = tasks.iter().filter(|task| task.parents.is_empty());
        let edits = |task, id| (Edit::AddFolder(task, id), Edit::RemoveFolder(task, id));
        Self::new(held, shown, top.map(|task| task.id).collect(), edits)
    }
}

impl<T: Copy + PartialEq> Members<T> {
    fn new(
        held: Vec<(TaskId, Vec<T>)>,
        shown: &[T],
        needs_one: Vec<TaskId>,
        edits: fn(TaskId, T) -> (Edit, Edit),
    ) -> Self {
        Self { held, picked: shown.to_vec(), decided: shown.to_vec(), needs_one, edits }
    }

    /// Whether a task keeps a value that was unpicked, because it has no other.
    pub fn is_waiting(&self, picked: &[T]) -> bool {
        self.held.iter().any(|(task, held)| {
            self.needs_one.contains(task)
                && !held.is_empty()
                && held.iter().all(|value| self.decided.contains(value) && !picked.contains(value))
        })
    }

    pub fn pick(&mut self, picked: &[T]) -> Vec<Edit> {
        // Only what is new. A value that was ticked before and that a task lacks by now was taken
        // away by somebody else.
        let new: Vec<T> = picked.iter().copied().filter(|v| !self.picked.contains(v)).collect();
        self.picked = picked.to_vec();
        self.decided
            .extend(picked.iter().filter(|v| !self.decided.contains(v)).collect::<Vec<_>>());
        let mut edits = Vec::new();
        for (task, held) in &mut self.held {
            let stays = |value: &T| picked.contains(value) || !self.decided.contains(value);
            let mut wanted: Vec<T> = held.iter().copied().filter(stays).collect();
            wanted.extend(new.iter().filter(|value| !held.contains(value)));
            if wanted.is_empty() && self.needs_one.contains(task) {
                continue;
            }
            // Added first, so that the task is never without any.
            let added = wanted.iter().filter(|value| !held.contains(value));
            edits.extend(added.map(|value| (self.edits)(*task, *value).0));
            let removed = held.iter().filter(|value| !wanted.contains(value));
            edits.extend(removed.map(|value| (self.edits)(*task, *value).1));
            *held = wanted;
        }
        edits
    }
}

#[cfg(test)]
mod tests {
    use demo::{Clock, DataSet};

    use super::*;

    const A: TaskId = TaskId(1);
    const B: TaskId = TaskId(2);

    /// A task of the demo as another one, without parents.
    fn task(id: TaskId, people: &[i64], folders: &[i64]) -> Task {
        let some = DataSet::new(&Clock::fixed()).records.into_iter().next().expect("a task").task;
        Task {
            id,
            assignees: people.iter().copied().map(ContactId).collect(),
            folders: folders.iter().copied().map(FolderId).collect(),
            parents: Vec::new(),
            ..some
        }
    }

    #[test]
    fn picking_changes_only_what_differs() {
        let tasks = [task(A, &[1], &[]), task(B, &[1, 2], &[])];
        let mut members = Members::people(&tasks, &[ContactId(1)]);
        let both = [ContactId(1), ContactId(2)];
        assert_eq!(members.pick(&both), [Edit::AddAssignee(A, ContactId(2))]);
        assert_eq!(
            members.pick(&both[..1]),
            [Edit::RemoveAssignee(A, ContactId(2)), Edit::RemoveAssignee(B, ContactId(2))]
        );
    }

    #[test]
    fn someone_on_one_task_only_stays_there() {
        let tasks = [task(A, &[1], &[]), task(B, &[1, 2], &[])];
        let mut members = Members::people(&tasks, &[ContactId(1)]);
        assert_eq!(
            members.pick(&[]),
            [Edit::RemoveAssignee(A, ContactId(1)), Edit::RemoveAssignee(B, ContactId(1))]
        );
        assert_eq!(members.held[1].1, [ContactId(2)]);
    }

    #[test]
    fn someone_a_colleague_took_off_does_not_come_back() {
        // The picker opened with 1 on it.
        let mut members = Members::people(&[task(A, &[], &[])], &[ContactId(1)]);
        let both = [ContactId(1), ContactId(2)];
        assert_eq!(members.pick(&both), [Edit::AddAssignee(A, ContactId(2))]);
        // Taking the tick off and setting it again is a choice.
        assert_eq!(members.pick(&both[1..]), []);
        assert_eq!(members.pick(&both), [Edit::AddAssignee(A, ContactId(1))]);
    }

    #[test]
    fn the_last_folder_goes_once_another_is_chosen() {
        let (one, two) = (FolderId(1), FolderId(2));
        let mut members = Members::folders(&[task(A, &[], &[1])], &[one]);
        assert_eq!(members.pick(&[]), []);
        assert!(members.is_waiting(&[]));
        assert_eq!(members.pick(&[two]), [Edit::AddFolder(A, two), Edit::RemoveFolder(A, one)]);
        assert!(!members.is_waiting(&[two]));
    }

    #[test]
    fn a_subtask_can_live_in_its_parent_only() {
        let one = FolderId(1);
        let subtask = Task { parents: vec![B], ..task(A, &[], &[1]) };
        let mut members = Members::folders(&[subtask], &[one]);
        assert_eq!(members.pick(&[]), [Edit::RemoveFolder(A, one)]);
    }
}
