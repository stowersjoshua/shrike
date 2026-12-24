//! Checks of [`Backend::take_snapshot`] and what belongs to it.

use std::sync::Arc;

use super::{Probe, ids, ok, wait};
use crate::{
    Backend, BackendError, Edit, EditBatch, InBin, KEPT_SNAPSHOTS, Scope, SearchQuery,
    SearchTarget, Snapshot, TakenBy, TaskId,
};

/// Makes one test per check of [`Backend::take_snapshot`], for backends that have snapshots. Used
/// like [`conformance_tests`](crate::conformance_tests), in a module of its own.
#[macro_export]
macro_rules! conformance_snapshot_tests {
    ($make:expr) => {
        $crate::conformance_tests! { @each $make;
            a_snapshot_stays_as_it_was,
            a_snapshot_accepts_no_edit,
            what_is_deleted_is_still_in_the_snapshot,
            a_snapshot_that_is_in_use_stays,
            snapshots_of_the_user_stay_and_others_give_way,
        }
    };
}

fn take(probe: &Probe, label: &str, by: TakenBy) -> Snapshot {
    ok(wait(probe.backend.take_snapshot(label.to_owned(), by)), "take_snapshot")
}

fn list(probe: &Probe) -> Vec<Snapshot> {
    ok(wait(probe.backend.snapshots()), "snapshots")
}

fn open(probe: &Probe, snapshot: &Snapshot) -> Arc<dyn Backend> {
    ok(wait(probe.backend.open_snapshot(snapshot.id)), "open_snapshot")
}

/// Everything that can be read is as it was, with the ids that things have now.
pub fn a_snapshot_stays_as_it_was(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let folder = probe.create_folder("Then", probe.folder);
    let id = probe.create(crate::NewTask {
        folder: Some(folder),
        description: "Once <b>written</b>".to_owned(),
        ..probe.new_task("Calibrate the zanzibar gyroscope")
    });
    let before = probe.tasks(Scope::Folder(probe.folder));
    let snapshot = take(&probe, "Before", TakenBy::User);
    assert_eq!((snapshot.label.as_str(), snapshot.by), ("Before", TakenBy::User));

    let later = probe.create(probe.new_task("Later"));
    probe.submit(vec![
        Edit::SetTitle(id, "Something else".to_owned()),
        Edit::SetStatus(id, probe.done),
        Edit::SetDescription(id, "Now this".to_owned()),
        Edit::RenameFolder(folder, "Now".to_owned()),
    ]);

    let past = open(&probe, &snapshot);
    let then = ok(wait(past.tasks(Scope::Folder(probe.folder))), "tasks");
    assert_eq!(ids(&then), ids(&before), "the same tasks as then");
    assert!(!ids(&then).contains(&later));
    let detail = ok(wait(past.detail(id)), "detail");
    assert_eq!(detail.task.title, "Calibrate the zanzibar gyroscope");
    assert_eq!(detail.task.status, super::find(&before, id).status);
    assert_eq!(detail.description, "Once <b>written</b>");
    assert_eq!(past.catalog().folders[&folder].title, "Then");
    let patch = ok(wait(past.patch(Scope::Folder(folder), vec![id, later])), "patch");
    assert_eq!(patch.present.iter().map(|task| task.id).collect::<Vec<_>>(), [id]);
    assert_eq!(patch.absent, [later]);
    let counts = ok(wait(past.folder_counts()), "folder_counts");
    assert_eq!(counts.get(&folder), Some(&1), "it was open then");
    let find = |text: &str| {
        let query = SearchQuery { text: text.to_owned(), limit: 100, full_text: false };
        let hits = ok(wait(past.search(query)), "search");
        hits.into_iter().any(|hit| hit.target == SearchTarget::Task(id))
    };
    assert!(find("zanzibar") && !find("something else"), "the words are those of then");

    let shown = probe.detail(id);
    assert_eq!(shown.task.title, "Something else", "the current data goes its own way");
    assert_eq!(probe.backend.catalog().folders[&folder].title, "Now");
}

pub fn a_snapshot_accepts_no_edit(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Task"));
    let saved = probe.backend.save_local("draft".to_owned(), "secret".to_owned());
    ok(wait(saved), "save_local");
    let snapshot = take(&probe, "", TakenBy::Agent);
    let past = open(&probe, &snapshot);
    let edit = Edit::SetTitle(id, "Changed".to_owned());
    let answer = wait(past.submit(EditBatch::one("Rename", edit)));
    assert!(matches!(answer, Err(BackendError::Invalid(_))), "accepted an edit: {answer:?}");
    assert_eq!(probe.detail(id).task.title, "Task");
    let local = ok(wait(past.load_local("draft".to_owned())), "load_local");
    assert_eq!(local, None, "drafts are nobody else's business");
}

/// So that it can be brought back, with the same id.
pub fn what_is_deleted_is_still_in_the_snapshot(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let folder = probe.create_folder("Crate", probe.folder);
    let id = probe.create(probe.new_task("Precious"));
    let snapshot = take(&probe, "Before", TakenBy::Itself);
    let nowhere = TaskId(i64::MAX);
    let bin = |what: &str| ok(wait(probe.backend.in_bin(vec![id, nowhere], vec![folder])), what);
    assert_eq!(bin("in_bin before"), InBin::default(), "nothing is in the bin yet");
    probe.submit(vec![Edit::DeleteTask(id), Edit::DeleteFolder(folder)]);
    let deleted = InBin { tasks: vec![id], folders: [(folder, vec![])].into() };
    assert_eq!(bin("in_bin after"), deleted, "what it was in is there");

    let past = open(&probe, &snapshot);
    assert_eq!(ok(wait(past.detail(id)), "detail").task.title, "Precious");
    assert!(past.catalog().folders.contains_key(&folder));
    probe.submit(vec![Edit::RestoreTask(id), Edit::RestoreFolder(folder)]);
    assert_eq!(probe.detail(id).task.title, "Precious");
    assert_eq!(bin("in_bin at last"), InBin::default());

    let inner = probe.create_folder("Inner", folder);
    probe.submit(vec![Edit::DeleteFolder(inner)]);
    probe.submit(vec![Edit::DeleteFolder(folder)]);
    let bin = ok(wait(probe.backend.in_bin(vec![], vec![folder, inner])), "in_bin of two");
    let expected = [(folder, vec![]), (inner, vec![folder])].into();
    assert_eq!(bin.folders, expected, "the inner one has to wait for the outer one");
}

pub fn a_snapshot_that_is_in_use_stays(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let first = take(&probe, "First", TakenBy::Itself);
    let second = take(&probe, "Second", TakenBy::Itself);
    open(&probe, &first);
    for number in 0..KEPT_SNAPSHOTS {
        take(&probe, &number.to_string(), TakenBy::Itself);
    }
    let left: Vec<_> = list(&probe).into_iter().map(|one| one.id).collect();
    assert_eq!(left.len(), KEPT_SNAPSHOTS + 1);
    assert!(left.contains(&first.id), "somebody repairs something from it");
    assert!(!left.contains(&second.id), "nobody has looked into this one");
    open(&probe, &first);
}

pub fn snapshots_of_the_user_stay_and_others_give_way(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    assert_eq!(list(&probe), []);
    let own = take(&probe, "Mine", TakenBy::User);
    let agents = take(&probe, "Agent", TakenBy::Agent);
    let first = take(&probe, "First", TakenBy::Itself);
    let mut all = vec![own.clone(), agents, first.clone()];
    for number in 0..KEPT_SNAPSHOTS {
        all.push(take(&probe, &number.to_string(), TakenBy::Itself));
    }
    all.retain(|one| one.id != first.id);
    all.reverse();
    assert_eq!(list(&probe), all, "latest first, without the oldest that nobody asked for");
    let gone = wait(probe.backend.open_snapshot(first.id));
    assert!(matches!(gone, Err(BackendError::NotFound)), "it was deleted");

    open(&probe, &own);
    ok(wait(probe.backend.delete_snapshot(own.id)), "delete_snapshot");
    ok(wait(probe.backend.delete_snapshot(own.id)), "deleting it twice");
    assert!(list(&probe).iter().all(|one| one.id != own.id));
    let gone = wait(probe.backend.open_snapshot(own.id));
    assert!(matches!(gone, Err(BackendError::NotFound)), "it can still be opened");
}
