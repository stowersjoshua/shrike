//! Checks of [`Backend::undo`].

use std::sync::Arc;

use super::{Probe, comparable, has, ok, wait};
use crate::{Backend, Edit, Importance, Schedule, Scope};

pub fn undo_reverts_a_whole_batch(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let a = probe.create(probe.planned("A"));
    let b = probe.create(probe.planned("B"));
    let before = [probe.task(a), probe.task(b)];
    let receipt = probe.submit(vec![
        Edit::SetTitle(a, "New".to_owned()),
        Edit::SetTitle(a, "Newer".to_owned()),
        Edit::SetStatus(b, probe.done),
        Edit::SetSchedule(b, Schedule::UNSCHEDULED),
        Edit::DeleteTask(a),
        Edit::CreateTask(probe.new_task("C")),
    ]);
    ok(wait(probe.backend.undo(receipt.undo)), "undo");
    for before in before {
        assert_eq!(comparable(&probe.task(before.id)), comparable(&before));
    }
    let set = probe.tasks(Scope::Folder(probe.folder));
    assert!(!has(&set, receipt.created[0]), "a task created by the batch is still there");
}

pub fn undo_keeps_later_edits(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Before"));
    let receipt = probe.submit(vec![Edit::SetTitle(id, "After".to_owned())]);
    probe.submit(vec![Edit::SetImportance(id, Importance::High)]);
    let later = probe.create(probe.new_task("Later"));
    ok(wait(probe.backend.undo(receipt.undo)), "undo");
    let task = probe.task(id);
    assert_eq!(task.title, "Before");
    assert_eq!(task.importance, Importance::High, "a later edit of another field is lost");
    assert_eq!(probe.task(later).title, "Later", "a later task is lost");
}

pub fn undoing_an_undo_brings_the_edit_back(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Before"));
    let mut receipt = probe.submit(vec![Edit::SetTitle(id, "After".to_owned())]);
    for expected in ["Before", "After", "Before"] {
        receipt = ok(wait(probe.backend.undo(receipt.undo)), "undo");
        assert_eq!(probe.task(id).title, expected);
    }
}
