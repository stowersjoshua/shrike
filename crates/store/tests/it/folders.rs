//! What the store makes of new, renamed and deleted folders.

use api::wire;
use model::{
    Edit, EditId, FolderId, Importance, NewFolder, NewTask, Problem, Resolution, Schedule,
};
use serde_json::json;
use store::{Confirmed, Intent, IntentState, StoreError, Trouble, Value};

use crate::support::{World, at, folder, folders, from};

fn new_folder(parent: FolderId, title: &str) -> Edit {
    Edit::CreateFolder(NewFolder { title: title.into(), parent })
}

fn new_task(folder: FolderId, title: &str) -> Edit {
    Edit::CreateTask(NewTask {
        title: title.into(),
        folder: Some(folder),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![],
        importance: Importance::Normal,
        description: String::new(),
        place: None,
    })
}

/// Wrike's row of a folder, as it was at this time.
fn row(id: &str, title: &str, parent: &str, second: i64) -> wire::Folder {
    let mut row = folder(id, &[parent], &[]);
    row.title = Some(title.into());
    row.updated_date = Some(at(second));
    row
}

fn with_mark(mut row: wire::Folder, create: &Intent) -> wire::Folder {
    row.metadata = Some(from(json!([{"key": "shrike-mark", "value": create.mark}])));
    row
}

impl World {
    fn make(&mut self, parent: &str, title: &str) -> (FolderId, model::Receipt) {
        let receipt = self.edit(new_folder(self.folder(parent), title));
        (receipt.folders[0], receipt)
    }

    fn folder_title(&self, id: FolderId) -> Option<String> {
        self.store.view().catalog().unwrap().folders.get(&id).map(|folder| folder.title.clone())
    }

    fn list(&mut self, rows: &[wire::Folder]) {
        let asked = self.store.next_request();
        self.store.write(|tx| tx.apply_folders(rows, false, asked)).unwrap();
    }

    fn set_aside(&mut self, id: EditId, trouble: &Trouble) {
        self.store.write(|tx| tx.set_aside(&[id], trouble)).unwrap();
    }

    fn resolve(&mut self, id: EditId, how: Resolution) -> Result<(), StoreError> {
        self.store.write(|tx| tx.resolve(id, how)).map(drop)
    }

    /// Everything that leaves now, oldest first.
    fn leaving(&self) -> Vec<Edit> {
        self.sendable().into_iter().map(|intent| intent.edit).collect()
    }
}

#[test]
fn cap_folders__offline_a_new_folder_survives_a_restart_with_what_is_in_it() {
    let mut w = World::with_tasks(1);
    let (outer, _) = w.make("YARD", "Rigging");
    let inner = w.edit(new_folder(outer, "Sails")).folders[0];
    let made = w.edit(new_task(inner, "Sew the jib")).created[0];
    w.edit(Edit::AddFolder(w.id("T1"), outer));
    let mut w = w.reopen();
    assert_eq!(w.folder_title(inner).as_deref(), Some("Sails"));
    assert_eq!(w.see(made).unwrap().folders, [inner]);
    assert_eq!(w.show("T1").folders, [w.folder("YARD"), outer]);

    // Each thing leaves once the folder it goes into exists.
    assert_eq!(w.leaving(), [new_folder(w.folder("YARD"), "Rigging")]);
    let create = w.sendable()[0].id;
    w.send(create);
    assert_eq!(w.leaving(), []);
    w.confirm(create, Confirmed::Folder(&row("NEW1", "Rigging", "YARD", 20)));
    assert_eq!(w.folder("NEW1"), outer, "it keeps its id");
    assert_eq!(w.leaving(), [new_folder(outer, "Sails"), Edit::AddFolder(w.id("T1"), outer)]);
    w.check();
}

/// The answer was lost, and a list shows the folder with our mark.
#[test]
fn cap_folders__once_a_list_with_the_mark_settles_a_lost_create() {
    let mut w = World::with_tasks(0);
    let (made, _) = w.make("YARD", "Rigging");
    let create = w.only();
    w.send(create.id);
    w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
    let mut w = w.reopen();
    assert_eq!(w.sendable(), [], "nobody knows whether it arrived");
    w.list(&[with_mark(row("NEW1", "Rigging", "YARD", 20), &create)]);
    assert_eq!(w.unsettled(), []);
    assert_eq!(w.folder("NEW1"), made);
    assert_eq!(w.folder_title(made).as_deref(), Some("Rigging"));
    w.check();
}

/// The list does not tell our mark, so the folder comes in as a stranger. Then the answer says that
/// it is ours, and what was done with the stranger belongs to it.
#[test]
fn a_folder_from_a_list_that_was_faster_than_the_answer_becomes_ours() {
    let mut w = World::with_tasks(1);
    let (made, _) = w.make("YARD", "Rigging");
    let create = w.only();
    w.send(create.id);
    let mut listed = row("NEW1", "Rigging", "YARD", 20);
    listed.child_ids = Some(vec!["NEW2".into()]);
    w.list(&[listed.clone(), row("NEW2", "Sails", "NEW1", 20)]);
    let stranger = w.folder("NEW1");
    assert_ne!(stranger, made);
    let id = w.id("T1");
    w.edit(Edit::AddFolder(id, stranger));
    w.edit(Edit::RenameFolder(stranger, "Ropes".into()));

    w.confirm(create.id, Confirmed::Folder(&listed));
    assert_eq!(w.folder("NEW1"), made);
    assert_eq!(w.folder_title(stranger), None);
    assert_eq!(w.folder_title(made).as_deref(), Some("Ropes"));
    let catalog = w.store.view().catalog().unwrap();
    assert_eq!(catalog.folders[&w.folder("NEW2")].parents, [made]);
    assert_eq!(w.show("T1").folders, [w.folder("YARD"), made]);
    let waiting: Vec<Edit> = w.unsettled().into_iter().map(|intent| intent.edit).collect();
    assert_eq!(waiting, [Edit::AddFolder(id, made), Edit::RenameFolder(made, "Ropes".into())]);
    w.check();
}

#[test]
fn a_list_that_was_asked_for_before_our_write_takes_nothing_away() {
    let mut w = World::with_tasks(0);
    let shed = w.folder("SHED");
    let before = w.store.next_request();
    let (made, _) = w.make("YARD", "Rigging");
    let create = w.only().id;
    w.send(create);
    w.confirm(create, Confirmed::Folder(&row("NEW1", "Rigging", "YARD", 20)));
    w.edit(Edit::RenameFolder(shed, "Hut".into()));
    let rename = w.only().id;
    w.send(rename);
    w.confirm(rename, Confirmed::Folder(&row("SHED", "Hut", "YARD", 21)));

    // It has another change of the same second.
    let mut rows = folders();
    rows.iter_mut().for_each(|row| row.updated_date = Some(at(21)));
    let (again, _) = w.store.write(|tx| tx.apply_folders(&rows, true, before)).unwrap();
    assert!(again.iter().any(|id| id.as_str() == "SHED"), "it has to be read again: {again:?}");
    assert_eq!(w.folder_title(made).as_deref(), Some("Rigging"));
    assert_eq!(w.folder_title(shed).as_deref(), Some("Hut"));
    w.check();
}

#[test]
fn cap_folders__rename_of_an_unsent_folder_travels_with_its_create() {
    let mut w = World::with_tasks(0);
    let (made, _) = w.make("YARD", "Rigging");
    let renamed = w.edit(Edit::RenameFolder(made, "Ropes".into()));
    assert_eq!(w.leaving(), [new_folder(w.folder("YARD"), "Ropes")]);
    w.undo(&renamed);
    assert_eq!(w.folder_title(made).as_deref(), Some("Rigging"));
    assert_eq!(w.leaving(), [new_folder(w.folder("YARD"), "Rigging")]);
    w.check();
}

#[test]
fn cap_folders__rename_shows_both_names_if_a_colleague_was_faster() {
    for (how, title, left) in [(Resolution::UseMine, "Hut", 1), (Resolution::Discard, "Cabin", 0)] {
        let mut w = World::with_tasks(0);
        let shed = w.folder("SHED");
        w.edit(Edit::RenameFolder(shed, "Hut".into()));
        w.list(&[row("SHED", "Cabin", "YARD", 20)]);
        let rename = w.only().id;
        w.set_aside(rename, &Trouble::Conflict);
        let [item] = w.store.view().attention().unwrap().try_into().unwrap();
        let Problem::Conflict { theirs, .. } = &item.problem else { panic!("{item:?}") };
        assert_eq!(theirs, "Cabin");
        w.resolve(rename, how).unwrap();
        assert_eq!(w.folder_title(shed).as_deref(), Some(title));
        assert_eq!(w.sendable().len(), left);
        w.check();
    }
}

/// The create arrived and its answer was lost. Before anybody knew, a colleague gave the folder
/// another name, and so did the user, who never saw the one of the colleague.
#[test]
fn cap_folders__rename_of_a_folder_whose_create_was_lost_expects_the_name_that_was_sent() {
    for (listed, is_again) in
        [("Rigging", false), ("Rigging", true), ("Cabin", false), ("Cabin", true)]
    {
        let mut w = World::with_tasks(0);
        let (made, _) = w.make("YARD", "Rigging");
        let create = w.only();
        w.send(create.id);
        w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
        if is_again {
            w.store.write(|tx| tx.requeue(&[create.id], None, true)).unwrap();
        }
        w.edit(Edit::RenameFolder(made, "Ropes".into()));
        w.edit(Edit::RenameFolder(made, "Lines".into()));
        w.list(&[with_mark(row("NEW1", listed, "YARD", 20), &create)]);
        let rename = w.only();
        assert_eq!(rename.edit, Edit::RenameFolder(made, "Lines".into()));
        assert_eq!(rename.expected, Value::Text("Rigging".into()), "{listed} {is_again}");
        w.check();
    }
}

#[test]
fn undo_and_redo_of_a_folder_work_at_every_stage() {
    // Before it leaves, nothing is left of it, and a redo makes the same one.
    let mut w = World::with_tasks(0);
    let (made, receipt) = w.make("YARD", "Rigging");
    let undone = w.undo(&receipt);
    assert_eq!((w.folder_title(made), w.sendable()), (None, vec![]));
    let again = w.undo(&undone);
    assert_eq!(again.folders, [made]);
    assert_eq!(w.leaving(), [new_folder(w.folder("YARD"), "Rigging")]);

    // While it is on its way, the deletion waits for it.
    let create = w.sendable()[0].id;
    w.send(create);
    let undone = w.undo(&again);
    assert_eq!((w.folder_title(made), w.sendable()), (None, vec![]));
    w.confirm(create, Confirmed::Folder(&row("NEW1", "Rigging", "YARD", 20)));
    assert_eq!(w.leaving(), [Edit::DeleteFolder(made)]);

    // Once it is deleted, a redo brings it back.
    let delete = w.sendable()[0].id;
    w.send(delete);
    let mut binned = row("NEW1", "Rigging", "YARD", 21);
    binned.scope = Some(wire::ItemScope::RbFolder);
    w.confirm(delete, Confirmed::Folder(&binned));
    assert_eq!((w.folder_title(made), w.unsettled()), (None, vec![]));
    w.undo(&undone);
    assert_eq!(w.folder_title(made).as_deref(), Some("Rigging"));
    assert_eq!(w.leaving(), [Edit::RestoreFolder(made)]);
    w.check();
}

#[test]
fn cap_folders__empty_only_here_as_well() {
    let mut w = World::with_tasks(1);
    let refused = |result: Result<_, StoreError>| match result {
        Err(error) => error.to_string(),
        Ok(_) => panic!("it is not empty"),
    };
    let yard = w.folder("YARD");
    let why = refused(w.try_edit(Edit::DeleteFolder(yard)));
    assert!(why.contains("1 folder") && why.contains("1 task"), "{why}");
    // Undoing its creation is a deletion, too.
    let (made, receipt) = w.make("YARD", "Rigging");
    w.edit(Edit::AddFolder(w.id("T1"), made));
    let why = refused(w.store.undo(receipt.undo, at(2000)));
    assert!(why.contains("1 task"), "{why}");
    assert_eq!(w.folder_title(made).as_deref(), Some("Rigging"));
    w.edit(Edit::RemoveFolder(w.id("T1"), made));
    w.undo(&receipt);
    assert_eq!((w.folder_title(made), w.unsettled()), (None, vec![]));
    w.check();
}

/// A colleague has deleted the folder that a new task and a move go into.
#[test]
fn what_goes_into_a_deleted_folder_can_bring_it_back_or_be_given_up() {
    let mut w = World::with_tasks(1);
    let (shed, id) = (w.folder("SHED"), w.id("T1"));
    let made = w.edit(new_task(shed, "Sweep")).created[0];
    w.edit(Edit::AddFolder(id, shed));
    let [create, add] = [w.unsettled()[0].id, w.unsettled()[1].id];
    let mut binned = row("SHED", "Folder SHED", "YARD", 20);
    binned.scope = Some(wire::ItemScope::RbFolder);
    w.list(&[binned]);
    assert_eq!(w.folder_title(shed), None);
    for edit in [create, add] {
        w.set_aside(edit, &Trouble::FolderGone);
    }
    let mut w = w.reopen();
    let items = w.store.view().attention().unwrap();
    let gone = Problem::FolderGone { title: "Folder SHED".into() };
    assert_eq!(items.iter().map(|item| &item.problem).collect::<Vec<_>>(), [&gone, &gone]);

    w.resolve(add, Resolution::Discard).unwrap();
    assert_eq!(w.show("T1").folders, [w.folder("YARD")]);
    w.resolve(create, Resolution::UseMine).unwrap();
    assert_eq!(w.folder_title(shed).as_deref(), Some("Folder SHED"));
    assert_eq!(w.see(made).unwrap().folders, [shed]);
    assert_eq!(w.leaving(), [Edit::RestoreFolder(shed)], "the task waits for its folder");
    let restore = w.sendable()[0].id;
    w.send(restore);
    w.confirm(restore, Confirmed::Folder(&row("SHED", "Folder SHED", "YARD", 21)));
    assert_eq!(w.leaving(), [new_task(shed, "Sweep")]);
    w.check();
}

#[test]
fn an_erased_folder_cannot_be_brought_back() {
    let mut w = World::with_tasks(1);
    let shed = w.folder("SHED");
    w.edit(Edit::AddFolder(w.id("T1"), shed));
    let add = w.only().id;
    let asked = w.store.next_request();
    w.store.write(|tx| tx.folder_gone(shed, asked)).unwrap();
    w.set_aside(add, &Trouble::FolderGone);
    let why = w.resolve(add, Resolution::UseMine).unwrap_err().to_string();
    assert!(why.contains("erased"), "{why}");
    assert_eq!(w.only().state, IntentState::Parked, "the question stays");
    w.resolve(add, Resolution::Discard).unwrap();
    assert_eq!(w.unsettled(), []);
    w.check();
}

/// Giving up a refused folder gives up what was moved into it with the same action, but nothing
/// that is only there.
#[test]
fn a_refused_folder_is_given_up_only_without_anything_in_it() {
    let mut w = World::with_tasks(2);
    let (yard, attic) = (w.folder("YARD"), w.folder("ATTIC"));
    let (one, two) = (w.id("T1"), w.id("T2"));
    let first = FolderId::in_batch(0);
    let edits = vec![
        new_folder(attic, "Rigging"),
        Edit::AddFolder(one, first),
        Edit::RemoveFolder(one, yard),
    ];
    let batch = model::EditBatch { label: "Move to New Folder".into(), edits };
    let made = w.store.submit(&batch, at(1100)).unwrap().0.folders[0];
    w.edit(Edit::AddFolder(two, made));
    let task = w.edit(new_task(made, "Sew the jib")).created[0];
    let create = w.sendable()[0].id;
    w.set_aside(create, &Trouble::Rejected("No access.".into()));

    assert!(w.resolve(create, Resolution::Discard).is_err());
    assert_eq!(w.show("T1").folders, [made], "nothing is given up halfway");
    w.edit(Edit::RemoveFolder(two, made));
    w.edit(Edit::AddFolder(task, attic));
    w.edit(Edit::RemoveFolder(task, made));
    w.resolve(create, Resolution::Discard).unwrap();
    assert_eq!(w.folder_title(made), None);
    assert_eq!((w.show("T1").folders, w.show("T2").folders), (vec![yard], vec![yard]));
    assert_eq!(w.see(task).unwrap().folders, [attic]);
    assert_eq!(w.leaving(), [new_task(attic, "Sew the jib")]);
    w.check();
}

/// Two moves of a task that is deleted by then: the first one must not go on alone, once the new
/// folder of the second one is gone.
#[test]
fn a_deleted_task_does_not_leave_its_folder_for_one_that_never_came() {
    let mut w = World::with_tasks(1);
    let (yard, attic) = (w.folder("YARD"), w.folder("ATTIC"));
    let task = w.id("T1");
    let first = FolderId::in_batch(0);
    let mut old = yard;
    let mut moves = Vec::new();
    for title in ["Rigging", "Sails"] {
        let edits = vec![
            new_folder(attic, title),
            Edit::AddFolder(task, first),
            Edit::RemoveFolder(task, old),
        ];
        let batch = model::EditBatch { label: "Move to New Folder".into(), edits };
        moves.push(w.store.submit(&batch, at(1100)).unwrap().0);
        old = moves.last().unwrap().folders[0];
    }
    let deleted = w.edit(Edit::DeleteTask(task));
    let gone = w.edit(Edit::DeleteFolder(old));
    let rigging = new_folder(attic, "Rigging");
    assert_eq!(w.leaving(), [rigging, Edit::DeleteTask(task)], "it stays where it is in Wrike");
    w.undo(&deleted);
    assert_eq!(w.show("T1").folders, [yard]);
    w.undo(&gone);
    assert_eq!(w.show("T1").folders, [old], "the moves are back with the folder");
    w.undo(&moves[1]);
    assert_eq!(w.show("T1").folders, moves[0].folders);
    w.undo(&moves[0]);
    assert_eq!(w.show("T1").folders, [yard]);
    assert_eq!(w.leaving(), []);
    w.check();
}

/// A move into a new folder was replaced by one to another place, and then the folder was deleted.
#[test]
fn undo_does_not_put_a_task_into_a_folder_that_never_came() {
    let mut w = World::with_tasks(1);
    let (yard, attic) = (w.folder("YARD"), w.folder("ATTIC"));
    let task = w.id("T1");
    let (made, _) = w.make("ATTIC", "Rigging");
    w.edit(Edit::AddFolder(task, made));
    let batch = model::EditBatch {
        label: "Move".into(),
        edits: vec![Edit::AddFolder(task, attic), Edit::RemoveFolder(task, made)],
    };
    let moved = w.store.submit(&batch, at(1100)).unwrap().0;
    let gone = w.edit(Edit::DeleteFolder(made));
    let why = w.store.undo(moved.undo, at(1200)).unwrap_err().to_string();
    assert!(why.contains("was deleted"), "{why}");
    let shown = w.show("T1").folders;
    assert!(shown.contains(&yard) && shown.contains(&attic) && shown.len() == 2, "{shown:?}");
    w.check();
    w.undo(&gone);
    w.undo(&moved);
    let shown = w.show("T1").folders;
    assert!(shown.contains(&yard) && shown.contains(&made) && shown.len() == 2, "{shown:?}");
    w.check();
}

fn moved(title: &str, task: model::TaskId, from: FolderId, to: FolderId) -> model::EditBatch {
    let edits = vec![Edit::AddFolder(task, to), Edit::RemoveFolder(task, from)];
    model::EditBatch { label: title.into(), edits }
}

/// The second move had replaced the first one, which must not wait for a task that never comes.
#[test]
fn nothing_is_left_of_a_new_task_that_is_given_up_or_deleted() {
    for is_refused in [true, false] {
        let mut w = World::with_tasks(1);
        let (yard, shed, attic) = (w.folder("YARD"), w.folder("SHED"), w.folder("ATTIC"));
        let made = w.edit(new_task(yard, "Sew the jib"));
        let task = made.created[0];
        w.store.submit(&moved("One", task, yard, shed), at(1100)).unwrap();
        let second = w.store.submit(&moved("Two", task, shed, attic), at(1101)).unwrap().0;
        if is_refused {
            let create = w.sendable()[0].id;
            w.set_aside(create, &Trouble::Rejected("No access.".into()));
            w.resolve(create, Resolution::Discard).unwrap();
        } else {
            let gone = w.edit(Edit::DeleteTask(task));
            w.undo(&second);
            assert_eq!(w.unsettled(), [], "it is deleted");
            w.undo(&gone);
            assert_eq!(w.see(task).unwrap().folders, [shed]);
            w.undo(&made);
        }
        assert_eq!(w.see(task), None);
        assert_eq!(w.unsettled(), []);
        w.check();
    }
}

#[test]
fn a_question_about_a_new_folder_that_is_deleted_by_then_can_be_answered() {
    let mut w = World::with_tasks(1);
    let (made, _) = w.make("YARD", "Rigging");
    let create = w.only().id;
    w.send(create);
    w.edit(Edit::DeleteFolder(made));
    w.set_aside(create, &Trouble::Rejected("It may have arrived.".into()));
    w.resolve(create, Resolution::Discard).unwrap();
    assert_eq!(w.unsettled(), []);
    assert_eq!(w.folder_title(made), None);
    w.check();
}

/// Wrike refused to delete it, and the user has used it again since.
#[test]
fn cap_folders__empty_only_also_if_the_user_insists() {
    let mut w = World::with_tasks(1);
    let shed = w.folder("SHED");
    w.edit(Edit::DeleteFolder(shed));
    let delete = w.only().id;
    w.set_aside(delete, &Trouble::Rejected("It is not empty.".into()));
    let task = w.edit(new_task(shed, "Sweep"));
    assert!(w.resolve(delete, Resolution::UseMine).is_err());
    assert_eq!(w.see(task.created[0]).unwrap().folders, [shed]);
    w.undo(&task);
    w.resolve(delete, Resolution::UseMine).unwrap();
    assert_eq!(w.leaving(), [Edit::DeleteFolder(shed)]);
    w.check();
}

/// Undoing the first of two moves and making it again leaves the task where the second one put it.
#[test]
fn half_a_move_is_never_made_again() {
    let mut w = World::with_tasks(1);
    let (yard, attic) = (w.folder("YARD"), w.folder("ATTIC"));
    let task = w.id("T1");
    let first = w.store.submit(&moved("There", task, yard, attic), at(1100)).unwrap().0;
    let add = w.sendable()[0].id;
    w.send(add);
    w.store.submit(&moved("And back", task, attic, yard), at(1101)).unwrap();
    let undone = w.undo(&first);
    assert_eq!(w.show("T1").folders, [yard]);
    w.undo(&undone);
    assert_eq!(w.show("T1").folders, [yard]);
    w.check();
}

/// Until the user has decided about a folder that does not come back, what was to go into it stays.
#[test]
fn a_task_is_seen_while_its_folder_does_not_come_back() {
    let mut w = World::with_tasks(1);
    let (yard, shed) = (w.folder("YARD"), w.folder("SHED"));
    let task = w.id("T1");
    let gone = w.edit(Edit::DeleteFolder(shed));
    let delete = w.only().id;
    w.send(delete);
    w.confirm(
        delete,
        Confirmed::Folder(&{
            let mut row = row("SHED", "Folder SHED", "YARD", 20);
            row.scope = Some(wire::ItemScope::RbFolder);
            row
        }),
    );
    w.undo(&gone);
    let restore = w.only().id;
    w.store.submit(&moved("Into it", task, yard, shed), at(1100)).unwrap();
    assert_eq!(w.show("T1").folders, [shed]);
    w.set_aside(restore, &Trouble::Rejected("No access.".into()));
    assert!(w.show("T1").folders.contains(&yard));
    w.check();
}

/// A move there and back, undone and made again, while a request about it was given up.
#[test]
fn moves_that_are_undone_twice_leave_the_task_where_it_was() {
    let mut w = World::with_tasks(1);
    let (yard, attic) = (w.folder("YARD"), w.folder("ATTIC"));
    let task = w.id("T1");
    let there = vec![Edit::AddFolder(task, attic), Edit::RemoveFolder(task, yard)];
    let back = vec![Edit::AddFolder(task, yard), Edit::RemoveFolder(task, attic)];
    let batch = |edits: Vec<Edit>| model::EditBatch { label: "Move".into(), edits };
    let arrive = |w: &mut World, id, second, folders: &[&str]| {
        let mut row = crate::support::task("T1", second);
        row.parent_ids = Some(folders.iter().map(|folder| (*folder).into()).collect());
        w.confirm(id, Confirmed::Task(&row));
    };
    let first = w.store.submit(&batch(there), at(1100)).unwrap().0;
    let add = w.unsettled()[0].id;
    w.send(add);
    let second = w.store.submit(&batch(back), at(1101)).unwrap().0;
    arrive(&mut w, add, 20, &["YARD", "ATTIC"]);
    let leave = w.unsettled()[0].id;
    w.send(leave);
    let second = w.undo(&second);
    w.store.write(|tx| tx.mark_uncertain(&[leave])).unwrap();
    w.store.write(|tx| tx.requeue(&[leave], None, true)).unwrap();
    assert_eq!(w.show("T1").folders, [attic]);
    let first = w.undo(&first);
    assert_eq!(w.show("T1").folders, [yard]);
    let leave = w.unsettled()[0].id;
    w.send(leave);
    let first = w.undo(&first);
    assert_eq!(w.show("T1").folders, [attic]);
    let second = w.undo(&second);
    assert_eq!(w.show("T1").folders, [yard]);
    w.undo(&second);
    assert_eq!(w.show("T1").folders, [attic]);
    w.undo(&first);
    assert_eq!(w.show("T1").folders, [yard]);
    w.check();
}
