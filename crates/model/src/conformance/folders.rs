//! Checks of edits that create, rename and delete folders.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{Probe, has, ok, wait};
use crate::{
    Backend, BackendError, Edit, EditBatch, Event, Folder, FolderId, FolderKind,
    NO_FOLDER_EDITS_YET, NewFolder, NewTask, Receipt, Scope, TaskId, UndoToken,
};

/// Whether the backend says that it cannot change folders yet. The edit names no real folder, so
/// that asking changes nothing.
pub fn refuses_folders(backend: &dyn Backend) -> bool {
    let edit = Edit::RenameFolder(FolderId(i64::MAX), "Name".to_owned());
    let answer = wait(backend.submit(EditBatch::one("Ask", edit)));
    answer == Err(BackendError::Invalid(NO_FOLDER_EDITS_YET.to_owned()))
}

pub fn new_folders_can_be_used_at_once(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let trials = probe.create_folder("  Sea trials ", probe.folder);
    let folder = probe.known_folder(trials);
    assert_eq!(folder.title, "Sea trials", "without the spaces around it");
    assert_eq!((&folder.kind, &folder.parents[..]), (&FolderKind::Folder, &[probe.folder][..]));
    assert!(probe.known_folder(probe.folder).children.contains(&trials), "the parent knows it");
    let catalog = probe.backend.catalog();
    assert_eq!(catalog.workflow_of(trials), catalog.workflow_of(probe.folder));
    assert!(probe.tasks(Scope::Folder(trials)).tasks.is_empty(), "it can be opened");

    // Each in a batch of its own, as when somebody works offline for a while.
    let inner = probe.create_folder("Night dives", trials);
    let new = probe.create(NewTask { folder: Some(inner), ..probe.new_task("Pack lamps") });
    let old = probe.create(probe.new_task("Charge batteries"));
    probe.submit(vec![Edit::AddFolder(old, inner)]);
    for folder in [inner, trials, probe.folder] {
        let set = probe.tasks(Scope::Folder(folder));
        assert!(has(&set, new) && has(&set, old), "{folder:?} shows what is in it and below");
    }
    probe.submit(vec![Edit::RemoveFolder(old, inner)]);
    assert!(!has(&probe.tasks(Scope::Folder(trials)), old));
}

/// "Move to New Folder" and everything like it is one action with one undo.
pub fn a_batch_can_use_the_folders_it_makes(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create(probe.new_task("Moves"));
    let (outer, inner) = (FolderId::in_batch(0), FolderId::in_batch(1));
    let receipt = probe.submit(vec![
        new_folder("Outer", probe.other),
        new_folder("Inner", outer),
        Edit::CreateTask(NewTask { folder: Some(inner), ..probe.new_task("New") }),
        Edit::AddFolder(id, outer),
        Edit::RemoveFolder(id, probe.folder),
        Edit::RenameFolder(inner, "Innermost".to_owned()),
    ]);
    let [outer, inner] = receipt.folders[..] else {
        panic!("the receipt must name both new folders, but has {:?}", receipt.folders);
    };
    let [new] = receipt.created[..] else { panic!("one task was created: {receipt:?}") };
    let check = |when: &str| {
        assert_eq!(probe.known_folder(outer).title, "Outer", "{when}");
        assert_eq!(probe.known_folder(inner).title, "Innermost", "{when}");
        assert_eq!(probe.known_folder(inner).parents, [outer], "{when}");
        assert_eq!(probe.detail(id).task.folders, [outer], "{when}");
        assert_eq!(probe.detail(new).task.folders, [inner], "{when}");
        assert!(!has(&probe.tasks(Scope::Folder(probe.folder)), id), "{when}");
    };
    check("at once");
    let mut token = receipt.undo;
    for _ in 0..2 {
        token = probe.undo(token).undo;
        assert_eq!(probe.task(id).folders, [probe.folder], "after undo");
        let catalog = probe.backend.catalog();
        let is_gone = |id| !catalog.folders.contains_key(&id);
        assert!(is_gone(outer) && is_gone(inner), "a new folder is still there after undo");
        assert_eq!(wait(probe.backend.detail(new)).err(), Some(BackendError::NotFound));
        token = probe.undo(token).undo;
        check("after redo, with the old ids");
    }

    // Only folders that are there by then have a name.
    let before = probe.outline();
    for edits in [
        vec![Edit::AddFolder(id, FolderId::in_batch(0)), new_folder("Late", probe.folder)],
        vec![new_folder("One", probe.folder), Edit::AddFolder(id, FolderId::in_batch(1))],
    ] {
        let batch = EditBatch { label: "Refuse".to_owned(), edits };
        let answer = wait(probe.backend.submit(batch.clone()));
        assert_eq!(answer, Err(BackendError::NotFound), "{batch:?}");
        assert_eq!(probe.outline(), before, "a refused batch changed a folder");
        assert_eq!(probe.detail(id).task.folders, [outer], "a refused batch moved a task");
    }
}

pub fn folder_edits_show_in_the_catalog_at_once(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let events = probe.backend.subscribe();
    let receipt = probe.submit(vec![
        new_folder("Before", probe.folder),
        Edit::CreateTask(NewTask { folder: Some(FolderId::in_batch(0)), ..probe.new_task("In") }),
    ]);
    let (id, task) = (receipt.folders[0], receipt.created[0]);
    wait_for_catalog(&events, Some(task));

    let is_there = || {
        let catalog = probe.backend.catalog();
        let is_child = catalog.folders[&probe.folder].children.contains(&id);
        assert_eq!(catalog.folders.contains_key(&id), is_child, "the parent says something else");
        is_child
    };
    let named = |title: &str| {
        wait_for_catalog(&events, None);
        assert_eq!(probe.known_folder(id).title, title);
    };
    let renamed = probe.submit(vec![Edit::RenameFolder(id, " After ".to_owned())]);
    named("After");
    let back = probe.undo(renamed.undo);
    named("Before");
    probe.undo(back.undo);
    named("After");

    probe.submit(vec![Edit::DeleteTask(task)]);
    let deleted = probe.submit(vec![Edit::DeleteFolder(id)]);
    wait_for_catalog(&events, None);
    assert!(!is_there(), "deleted");
    let gone = wait(probe.backend.tasks(Scope::Folder(id)));
    assert_eq!(gone.err(), Some(BackendError::NotFound), "a deleted folder cannot be opened");
    let back = probe.undo(deleted.undo);
    named("After");
    assert!(is_there(), "the deletion was undone");
    probe.undo(back.undo);
    assert!(!is_there(), "deleted again");
    probe.submit(vec![Edit::RestoreFolder(id)]);
    assert!(is_there(), "restored");
    assert_eq!(probe.known_folder(id).title, "After");
}

/// Wrike deletes what is in a folder with it, so there must be nothing.
pub fn folders_with_something_in_them_stay(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create_folder("Crowded", probe.folder);
    let refused = |what: &str| {
        let answer = wait(probe.backend.submit(EditBatch::one("Delete", Edit::DeleteFolder(id))));
        let Err(BackendError::Invalid(why)) = answer else {
            panic!("a folder with {what} was deleted: {answer:?}")
        };
        assert!(why.contains("Crowded") && why.contains(what), "{what} is not in “{why}”");
        assert_eq!(probe.known_folder(id).title, "Crowded");
    };
    let inner = probe.create_folder("Inner", id);
    refused("1 folder");
    let new = probe.create(NewTask { folder: Some(id), ..probe.new_task("New") });
    let old = probe.create(probe.new_task("Old"));
    probe.submit(vec![Edit::AddFolder(old, id)]);
    refused("1 folder and 2 tasks");
    probe.submit(vec![Edit::DeleteFolder(inner), Edit::RemoveFolder(old, id)]);
    refused("1 task");
    // What the batch itself does first counts.
    probe.submit(vec![Edit::DeleteTask(new), Edit::DeleteFolder(id)]);
    assert!(!probe.backend.catalog().folders.contains_key(&id), "nothing is in it anymore");
    assert_eq!(probe.task(old).title, "Old");
}

pub fn undoing_a_new_folder_needs_it_to_be_empty(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let moved = probe.create(probe.new_task("Moved"));
    let receipt = probe.submit(vec![
        new_folder("Collected", probe.folder),
        Edit::AddFolder(moved, FolderId::in_batch(0)),
        Edit::RemoveFolder(moved, probe.folder),
    ]);
    let id = receipt.folders[0];
    let later = probe.create(NewTask { folder: Some(id), ..probe.new_task("Later") });

    let answer = wait(probe.backend.undo(receipt.undo));
    let Err(BackendError::Invalid(why)) = answer else {
        panic!("a folder with a task in it was undone: {answer:?}")
    };
    assert!(why.contains("Collected") && why.contains("1 task"), "“{why}” does not say why");
    assert_eq!(probe.known_folder(id).title, "Collected");
    assert_eq!(probe.detail(moved).task.folders, [id], "half of the batch was undone");
    assert_eq!(probe.detail(later).task.folders, [id]);

    probe.submit(vec![Edit::AddFolder(later, probe.other), Edit::RemoveFolder(later, id)]);
    probe.undo(receipt.undo);
    assert!(!probe.backend.catalog().folders.contains_key(&id), "it can be tried again");
    assert_eq!(probe.task(moved).folders, [probe.folder]);
    assert_eq!(probe.detail(later).task.folders, [probe.other]);
}

pub fn senseless_folder_edits_are_refused(backend: Arc<dyn Backend>) {
    let probe = Probe::new(backend);
    let id = probe.create_folder("Fine", probe.folder);
    let before = probe.outline();
    let Some(space) = probe.backend.catalog().spaces.first().copied() else {
        panic!("the backend needs at least one space");
    };
    let name = || "Name".to_owned();
    let nowhere = FolderId(i64::MAX);
    let refuse = |edit: Edit| {
        let answer = wait(probe.backend.submit(EditBatch::one("Refuse", edit.clone())));
        let Err(error) = answer else { panic!("{edit:?} makes no sense") };
        error
    };
    for edit in [
        new_folder(" ", probe.folder),
        Edit::RenameFolder(id, "\t".to_owned()),
        Edit::RenameFolder(space, name()),
        Edit::DeleteFolder(space),
    ] {
        let error = refuse(edit.clone());
        assert!(matches!(error, BackendError::Invalid(_)), "{edit:?} gave {error:?}");
    }
    for edit in [
        new_folder("Name", nowhere),
        Edit::RenameFolder(nowhere, name()),
        Edit::DeleteFolder(nowhere),
        Edit::RestoreFolder(nowhere),
        new_folder("Name", FolderId::in_batch(0)),
    ] {
        assert_eq!(refuse(edit.clone()), BackendError::NotFound, "{edit:?}");
    }
    assert_eq!(probe.outline(), before, "a refused edit changed a folder");
}

fn new_folder(title: &str, parent: FolderId) -> Edit {
    Edit::CreateFolder(NewFolder { title: title.to_owned(), parent })
}

/// Waits until the catalog has changed. The given task must not have been announced by then.
fn wait_for_catalog(events: &async_channel::Receiver<Event>, not_yet: Option<TaskId>) {
    loop {
        match wait(events.recv()) {
            Ok(Event::CatalogChanged) => return,
            Ok(Event::Changed(changes)) => assert!(
                !not_yet.is_some_and(|task| changes.tasks.contains(&task)),
                "a task was announced before the folder it is in"
            ),
            Ok(_) => {}
            Err(_) => panic!("the backend closed the channel of a subscriber"),
        }
    }
}

impl Probe {
    fn create_folder(&self, title: &str, parent: FolderId) -> FolderId {
        let receipt = self.submit(vec![new_folder(title, parent)]);
        let [id] = receipt.folders[..] else {
            panic!("the receipt must name the new folder, but has {:?}", receipt.folders);
        };
        id
    }

    fn known_folder(&self, id: FolderId) -> Folder {
        let catalog = self.backend.catalog();
        catalog.folders.get(&id).unwrap_or_else(|| panic!("{id:?} is not in the catalog")).clone()
    }

    /// All folders, without what a server adds to them later.
    fn outline(&self) -> BTreeMap<FolderId, (String, Vec<FolderId>)> {
        let catalog = self.backend.catalog();
        let folders = catalog.folders.values();
        folders.map(|f| (f.id, (f.title.clone(), f.parents.clone()))).collect()
    }

    fn undo(&self, token: UndoToken) -> Receipt {
        ok(wait(self.backend.undo(token)), "undo")
    }
}
