//! Values that a task has several of, while a picker for them is open: people, folders, and the
//! choices of a custom field.
//!
//! A colleague may change the same values in the meantime. Only what the user ticked or unticked
//! may change, everything else stays as it is by then.

use gtk::prelude::*;
use model::{Catalog, ContactId, Edit, FolderId, Task, TaskId};

use crate::{Pick, folder_picker};

/// What a picker says when a task would be left without a folder.
const NEEDS_FOLDER: &str = "A task needs a folder. Choose the new one as well";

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

/// What was ticked in a picker for a field that Wrike only takes as a whole list.
///
/// People and folders are added and removed one by one, see [`Members`]. For a custom field the
/// whole list has to be sent, so it is put together from the newest one.
#[derive(Debug)]
pub struct Chosen<T> {
    picked: Vec<T>,
    /// What the user ticked or unticked. These follow the picker, all others the newest list.
    touched: Vec<T>,
}

impl<T: Clone + PartialEq> Chosen<T> {
    /// `shown` is what the picker had ticked when it opened.
    pub fn new(shown: &[T]) -> Self {
        Self { picked: shown.to_vec(), touched: Vec::new() }
    }

    /// The list to store. `newest` is the value of the task as it is now.
    pub fn pick(&mut self, picked: &[T], newest: &[T]) -> Vec<T> {
        let on = picked.iter().filter(|value| !self.picked.contains(value));
        let off = self.picked.iter().filter(|value| !picked.contains(value));
        let new: Vec<T> =
            on.chain(off).filter(|value| !self.touched.contains(value)).cloned().collect();
        self.touched.extend(new);
        self.picked = picked.to_vec();
        self.over(newest)
    }

    /// The choices so far on top of a newer value, without another one.
    pub fn over(&self, newest: &[T]) -> Vec<T> {
        let stays = |value: &&T| self.picked.contains(value) || !self.touched.contains(value);
        let mut list: Vec<T> = newest.iter().filter(stays).cloned().collect();
        let added = self.picked.iter().filter(|v| self.touched.contains(v) && !newest.contains(v));
        list.extend(added.cloned());
        list
    }
}

/// What all of these tasks have in common, in the order of the first.
pub fn common<T: Clone + PartialEq>(tasks: &[Task], of: impl Fn(&Task) -> &[T]) -> Vec<T> {
    let Some((first, rest)) = tasks.split_first() else { return Vec::new() };
    let mut shared = of(first).to_vec();
    shared.retain(|value| rest.iter().all(|task| of(task).contains(value)));
    shared
}

/// Folders for tasks that are in some already. `on_pick` tells whether a task has to stay where it
/// is until another folder is chosen, and then the picker says so.
pub fn place_picker(
    catalog: &Catalog,
    selected: Vec<FolderId>,
    on_pick: impl Fn(&[FolderId]) -> bool + 'static,
) -> gtk::Popover {
    let note = gtk::Label::builder()
        .label(NEEDS_FOLDER)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dimmed", "caption"])
        .margin_start(12)
        .margin_end(12)
        .margin_top(8)
        .margin_bottom(10)
        .accessible_role(gtk::AccessibleRole::Alert)
        .visible(false)
        .build();
    let popover = folder_picker(catalog, selected, Pick::Many, {
        let note = note.clone();
        move |picked| note.set_visible(on_pick(picked))
    });
    if let Some(list) = popover.child() {
        popover.set_child(gtk::Widget::NONE);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&list);
        content.append(&note);
        popover.set_child(Some(&content));
    }
    popover
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use model::{Importance, Schedule, StatusId, SyncState};

    use super::*;

    const A: TaskId = TaskId(1);
    const B: TaskId = TaskId(2);

    fn task(id: TaskId, people: &[i64], folders: &[i64]) -> Task {
        Task {
            id,
            title: "Rinse the sensors".to_owned(),
            status: StatusId(1),
            importance: Importance::Normal,
            schedule: Schedule::UNSCHEDULED,
            assignees: people.iter().copied().map(ContactId).collect(),
            folders: folders.iter().copied().map(FolderId).collect(),
            parents: Vec::new(),
            rank: String::new(),
            author: None,
            created: Timestamp::UNIX_EPOCH,
            updated: Timestamp::UNIX_EPOCH,
            completed: None,
            fields: Default::default(),
            item_type: None,
            attachment_count: 0,
            comment_count: 0,
            recurring: false,
            permalink: None,
            sync: SyncState::Synced,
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

    #[test]
    fn a_list_keeps_what_a_colleague_changed_in_it() {
        let mut chosen = Chosen::new(&["a", "b", "c"]);
        // Somebody took "c" away and added "x" since the picker opened.
        assert_eq!(chosen.pick(&["a", "b", "c", "d"], &["a", "b", "x"]), ["a", "b", "x", "d"]);
        // The next click comes before the last one is in the newest list.
        assert_eq!(chosen.pick(&["b", "c", "d"], &["a", "b", "x"]), ["b", "x", "d"]);
        assert_eq!(chosen.over(&["y", "a", "b"]), ["y", "b", "d"]);
        // Taken back in the picker, and ticked by hand although it was gone.
        assert_eq!(chosen.pick(&["a", "b"], &["b", "x", "d"]), ["b", "x", "a"]);
        assert_eq!(chosen.pick(&["a", "b", "c"], &["b", "x", "a"]), ["b", "x", "a", "c"]);
    }

    #[test]
    fn a_colleague_who_chose_the_same_changes_nothing() {
        let mut chosen = Chosen::new(&["a", "b"]);
        assert_eq!(chosen.pick(&["a", "b", "c"], &["c", "a", "b"]), ["c", "a", "b"]);
        assert_eq!(chosen.pick(&["b", "c"], &["c", "b"]), ["c", "b"]);
    }
}
