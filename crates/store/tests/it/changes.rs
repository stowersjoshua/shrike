//! What the sync engine is told about changes, so that it does not have to read everything.

use std::sync::atomic::Ordering;

use crate::support::{World, at, comment, link};
use api::{Id, wire};
use model::{Edit, EditBatch, EditId, LinkId};
use store::{Confirmed, Entity, StoreError, Trouble, Value};

#[test]
fn changed_edits_are_named_once_whoever_changed_them() {
    let mut w = World::with_tasks(3);
    assert_eq!(w.store.changed_edits(), []);
    let first = w.rename("T1", "Oak");
    w.rename("T2", "Elm");
    let ids: Vec<_> = w.unsettled().iter().map(|edit| edit.id).collect();
    assert_eq!(w.store.changed_edits(), ids);
    assert_eq!(w.store.changed_edits(), [], "nothing since");

    w.send(ids[0]);
    assert_eq!(w.store.changed_edits(), [ids[0]]);
    w.confirm(ids[0], Confirmed::Seen);
    assert_eq!(w.store.changed_edits(), [ids[0]], "a settled one counts as changed");
    w.undo(&first);
    assert!(!w.store.changed_edits().is_empty());

    // A write that fails changes nothing.
    let before = w.store.view().pending_count().unwrap();
    let failed = w.store.write(|tx| {
        tx.set_aside(&[ids[1]], &Trouble::Conflict)?;
        Err::<(), _>(StoreError::NotFound)
    });
    assert!(failed.is_err());
    assert_eq!(w.store.view().pending_count().unwrap(), before);
    let (_, changes) = w.store.write(|tx| tx.set_aside(&[ids[1]], &Trouble::Conflict)).unwrap();
    assert_eq!((changes.pending, changes.attention), (Some(before - 1), Some(1)));
}

#[test]
fn an_edit_costs_the_same_however_many_wait() {
    let work = |waiting: usize| {
        let mut w = World::with_tasks(300);
        let ids: Vec<_> = (1..=300).map(|n| w.id(&format!("T{n}"))).collect();
        let edits = ids.iter().skip(1).take(waiting);
        let edits = edits.map(|id| Edit::SetTitle(*id, "Many".into())).collect();
        w.store.submit(&EditBatch { label: "Many".into(), edits }, at(2000)).unwrap();
        let count = w.store.count_work().unwrap();
        w.rename("T1", "Oak");
        count.load(Ordering::Relaxed)
    };
    let (alone, among_many) = (work(1), work(299));
    assert!(among_many < alone + alone / 5, "{alone} steps with 1 and {among_many} with 299");
}

#[test]
fn the_ends_of_a_link_are_known_until_wrike_says_otherwise() {
    let mut w = World::with_tasks(3);
    let (one, two, three) = (w.id("T1"), w.id("T2"), w.id("T3"));
    let asked = w.store.next_request();
    let links = [link("L1", "T1", "T2"), link("L2", "T1", "T3")];
    w.store.write(|tx| tx.apply_links(&links, asked)).unwrap();
    let changed = w.store.changed_links();
    assert_eq!(changed.len(), 2);
    let view = w.store.view();
    assert_eq!(view.link_ends(changed[0]).unwrap(), Some((one, two)));
    assert_eq!(view.link_ends(LinkId(99)).unwrap(), None);
    assert_eq!(view.successors(one).unwrap(), [two, three]);
    assert_eq!(view.predecessors(three).unwrap(), [one]);

    // The user's edit does not count, because Wrike still moves the other task.
    w.edit(Edit::RemoveLink(changed[0]));
    assert_eq!(w.store.view().successors(one).unwrap(), [two, three]);
    let asked = w.store.next_request();
    w.store.write(|tx| tx.links_gone(&["L1".into()], asked)).unwrap();
    assert_eq!(w.store.view().successors(one).unwrap(), [three]);
    assert_eq!(w.store.view().link_ends(changed[0]).unwrap(), Some((one, two)));
}

#[test]
fn an_edit_names_what_it_needs_and_what_it_changes() {
    let mut w = World::with_tasks(2);
    let (one, two) = (w.id("T1"), w.id("T2"));
    w.edit(Edit::AddParent(one, two));
    let edit = w.only();
    assert_eq!(edit.entity, Entity::Task(one));
    let mut names = edit.names;
    names.sort();
    assert_eq!(names, [Entity::Task(one), Entity::Task(two)]);
}

#[test]
fn a_comment_that_cannot_be_read_stays() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let all = [comment("C1", "T1", "First", 10), comment("C2", "T1", "Second", 20)];
    let asked = w.store.next_request();
    w.store.write(|tx| tx.apply_task_comments(id, &all, asked)).unwrap();
    let asked = w.store.next_request();
    let unreadable = [Id::from("C2")];
    w.store.write(|tx| tx.apply_task_comments_but(id, &[], &unreadable, asked)).unwrap();
    let detail = w.store.view().detail(id).unwrap().unwrap();
    assert_eq!(detail.comments.len(), 1);
    assert_eq!(detail.comments[0].markup, "Second");
    w.check();
}

#[test]
fn a_task_that_was_missing_in_the_future_gets_a_second_look() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    // The clock was two days ahead.
    let ahead = at(2 * 24 * 3600);
    assert!(!w.store.write(|tx| tx.report_missing(id, ahead)).unwrap().0);
    assert!(!w.store.write(|tx| tx.report_missing(id, at(1000))).unwrap().0);
    assert!(w.store.write(|tx| tx.report_missing(id, at(1600))).unwrap().0);
    assert!(w.see(id).is_none());
}

#[test]
fn writes_fail_when_a_test_says_so() {
    let mut w = World::with_tasks(1);
    w.store.fail_after(1);
    w.rename("T1", "Oak");
    assert!(w.try_edit(Edit::SetTitle(w.id("T1"), "Elm".into())).is_err());
    let w = w.reopen();
    assert_eq!(w.title("T1"), "Oak");
}

#[test]
fn an_answer_says_what_it_has_in_the_slot_of_an_edit() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.edit(Edit::SetTitle(id, "Oak".into()));
    w.edit(Edit::DeleteTask(id));
    let edits: Vec<_> = [1, 2].map(|n| w.store.view().intent(EditId(n)).unwrap()).into();
    let shown = wire::Task {
        id: "T1".into(),
        title: Some("Elm".into()),
        scope: Some(wire::ItemScope::RbTask),
        ..Default::default()
    };
    let empty = wire::Task { id: "T1".into(), ..Default::default() };
    let (told, _) = w
        .store
        .write(|tx| {
            let mut told = Vec::new();
            for answer in [&shown, &empty] {
                for edit in &edits {
                    told.push(tx.told_value(edit, &Confirmed::Task(answer))?);
                }
            }
            Ok(told)
        })
        .unwrap();
    let expected = [Some(Value::Text("Elm".into())), Some(Value::Exists(false)), None, None];
    assert_eq!(told, expected);
}

/// A colleague deletes the task before the user's own deletion gets there, and that one is refused.
/// Taking it back restores the task, and that can be taken back as well.
#[test]
fn a_deletion_that_somebody_else_was_faster_with_can_be_made_again() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let edits = vec![Edit::DeleteTask(id)];
    let batch = EditBatch { label: "Delete".into(), edits };
    let (receipt, _) = w.store.submit(&batch, w.now).unwrap();
    let deletion = w.unsettled()[0].id;
    w.send(deletion);
    let mut told = crate::support::task("T1", 5000);
    told.scope = serde_json::from_value("RbTask".into()).ok();
    w.fetch(&told);
    let refused = Trouble::Rejected("The task is in the Recycle Bin".into());
    w.store.write(|tx| tx.set_aside(&[deletion], &refused)).unwrap();
    let undo = w.undo(&receipt);
    let restore = w.unsettled()[0].id;
    w.send(restore);
    w.confirm(restore, Confirmed::Task(&crate::support::task("T1", 9000)));
    assert!(w.store.view().task(id).unwrap().is_some());
    w.undo(&undo);
    assert!(w.store.view().task(id).unwrap().is_none());
    assert_eq!(w.unsettled().len(), 1);
    w.check();
}
