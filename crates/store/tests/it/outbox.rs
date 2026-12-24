//! What happens to the user's edits between the keyboard and Wrike.

use crate::support::{World, at, comment, day, link, planned, task};
use model::{
    Edit, EditBatch, EditId, FieldValue, Importance, LinkKind, NewTask, Problem, Resolution,
    Schedule, Side, SyncState, TaskId,
};
use store::{Confirmed, Entity, Intent, IntentState, StoreError, Trouble, Value};

fn new_task(world: &World, title: &str) -> NewTask {
    NewTask {
        title: title.into(),
        folder: Some(world.folder("YARD")),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![],
        importance: Importance::Normal,
        description: String::new(),
        place: None,
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

#[test]
fn an_edit_shows_at_once_and_remembers_what_the_user_saw() {
    let mut w = World::with_tasks(1);
    let (_, changes) = w.try_edit(Edit::SetTitle(w.id("T1"), "Oak".into())).unwrap();
    assert_eq!(changes.tasks.tasks, [w.id("T1")]);
    assert_eq!(changes.pending, Some(1));
    let shown = w.show("T1");
    assert_eq!((shown.title.as_str(), shown.sync), ("Oak", SyncState::Pending));
    let intent = w.only();
    assert_eq!((intent.expected, intent.wanted), (text("Task T1"), text("Oak")));

    // The seen value stays, whatever Wrike sends in the meantime.
    let mut newer = task("T1", 20);
    newer.title = Some("Elm".into());
    assert!(w.fetch(&newer).is_empty(), "covered by the edit");
    assert_eq!(w.title("T1"), "Oak");
    assert_eq!(w.only().expected, text("Task T1"));
    assert_eq!(w.store.view().current_value(w.only().id).unwrap(), text("Elm"));
    w.check();
}

#[test]
fn cap_offline_edits__restart_edits_survive() {
    let mut w = World::with_tasks(1);
    let created = w.edit(Edit::CreateTask(new_task(&w, "Plant tree"))).created[0];
    w.rename("T1", "Oak");
    let ids: Vec<_> = w.sendable().iter().map(|i| i.id).collect();
    assert_eq!(ids.len(), 2);
    w.send(ids[0]);
    let mut w = w.reopen();
    assert_eq!(w.title("T1"), "Oak");
    assert_eq!(w.see(created).unwrap().title, "Plant tree");
    // Nobody knows whether the request arrived, so it must be checked and not sent again.
    let states: Vec<_> = w.unsettled().iter().map(|i| i.state).collect();
    assert_eq!(states, [IntentState::Uncertain, IntentState::Queued]);
    assert_eq!(w.sendable().len(), 1);
    w.check();
}

#[test]
fn edits_of_one_field_become_one_request() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    let second = w.rename("T1", "Elm");
    let intent = w.only();
    assert_eq!((&intent.expected, &intent.wanted), (&text("Task T1"), &text("Elm")));

    w.undo(&second);
    assert_eq!(w.title("T1"), "Oak");
    assert_eq!(w.only().wanted, text("Oak"));
    w.undo(&first);
    assert_eq!(w.show("T1").sync, SyncState::Synced);
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn cap_undo__unsent_edit_disappears() {
    let mut w = World::with_tasks(1);
    let before = w.show("T1");
    let receipt = w.rename("T1", "Oak");
    assert_eq!(w.sendable().len(), 1);
    w.undo(&receipt);
    assert_eq!(w.show("T1"), before);
    assert!(w.sendable().is_empty());
    assert_eq!(w.store.view().pending_count().unwrap(), 0);
}

#[test]
fn undoing_an_older_edit_keeps_the_newer_one() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    let second = w.rename("T1", "Elm");
    w.undo(&first);
    assert_eq!(w.title("T1"), "Elm");
    w.undo(&second);
    assert_eq!(w.title("T1"), "Task T1");
    w.check();
}

#[test]
fn adding_and_removing_cancel_out() {
    let mut w = World::with_tasks(1);
    let (id, ben) = (w.id("T1"), w.person("Ben"));
    w.edit(Edit::AddAssignee(id, ben));
    let removed = w.edit(Edit::RemoveAssignee(id, ben));
    assert!(w.unsettled().is_empty());
    assert_eq!(w.show("T1").sync, SyncState::Synced);
    w.undo(&removed);
    assert_eq!(w.show("T1").assignees, [ben]);
    assert_eq!(w.only().edit, Edit::AddAssignee(id, ben));
    // Doing the same again is not another request.
    w.edit(Edit::AddAssignee(id, ben));
    w.only();
    w.check();
}

#[test]
fn returning_to_the_server_value_sends_nothing() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    w.rename("T1", "Task T1");
    assert!(w.unsettled().is_empty());

    // Unless a request is on its way that would change it.
    w.rename("T1", "Oak");
    let id = w.only().id;
    w.send(id);
    w.rename("T1", "Task T1");
    assert_eq!(w.unsettled().len(), 2);
    assert!(w.sendable().is_empty());
    let mut answer = task("T1", 20);
    answer.title = Some("Oak".into());
    w.confirm(id, Confirmed::Task(&answer));
    let left = w.only();
    assert_eq!((left.expected, left.wanted), (text("Oak"), text("Task T1")));
    assert_eq!(w.sendable().len(), 1);
    w.check();
}

#[test]
fn edits_travel_with_a_create() {
    let mut w = World::with_tasks(1);
    let created = w.edit(Edit::CreateTask(new_task(&w, "Plant tree")));
    let id = created.created[0];
    let shown = w.see(id).unwrap();
    assert_eq!(shown.status, w.status("New"), "the first status of the folder's workflow");
    assert_eq!((shown.sync, shown.permalink), (SyncState::Pending, None));
    assert!(shown.rank > w.show("T1").rank);

    let ben = w.person("Ben");
    let renamed = w.edit(Edit::SetTitle(id, "Plant oak".into()));
    w.edit(Edit::AddAssignee(id, ben));
    w.edit(Edit::SetDescription(id, "<b>big</b>".into()));
    let size = w.field("Size");
    w.edit(Edit::SetField(id, size, Some(FieldValue::Number("3".into()))));

    let sendable = w.sendable();
    assert_eq!(sendable.len(), 1, "the field waits for the task's id");
    let mut expected = new_task(&w, "Plant oak");
    expected.assignees = vec![ben];
    expected.description = "<b>big</b>".into();
    assert_eq!(sendable[0].edit, Edit::CreateTask(expected));

    w.undo(&renamed);
    assert_eq!(w.see(id).unwrap().title, "Plant tree");

    // Changes made while the request is on its way are sent afterward.
    let create = w.sendable()[0].id;
    w.send(create);
    w.edit(Edit::SetTitle(id, "Plant elm".into()));
    let mut answer = task("T9", 20);
    answer.title = Some("Plant tree".into());
    answer.responsible_ids = Some(vec!["BEN".into()]);
    answer.description = Some("<b>big</b>".into());
    let changes = w.confirm(create, Confirmed::Task(&answer));
    assert_eq!(changes.tasks.tasks, [id]);
    assert_eq!(w.id("T9"), id, "the local id stays");
    assert_eq!(w.see(id).unwrap().title, "Plant elm");
    let left: Vec<_> = w.sendable().into_iter().map(|i| i.edit).collect();
    assert_eq!(left.len(), 2);
    assert!(left.contains(&Edit::SetTitle(id, "Plant elm".into())));
    w.check();
}

#[test]
fn edits_that_were_added_to_a_create_after_it_left_are_not_lost() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Plant tree"))).created[0];
    let create = w.only();
    w.send(create.id);
    w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
    // The check finds nothing, so it waits to be sent again, and the user goes on.
    w.store.write(|tx| tx.requeue(&[create.id], None, true)).unwrap();
    w.edit(Edit::SetTitle(id, "Plant oak".into()));
    assert_eq!(w.only().id, create.id);
    // But the first request did arrive, late.
    let mut late = task("T9", 20);
    late.title = Some("Plant tree".into());
    late.metadata =
        Some(vec![api::wire::Metadata { key: store::MARK_KEY.into(), value: Some(create.mark) }]);
    w.fetch(&late);
    assert_eq!(w.id("T9"), id);
    assert_eq!(w.see(id).unwrap().title, "Plant oak");
    let left = w.only();
    assert_eq!(left.edit, Edit::SetTitle(id, "Plant oak".into()));
    assert_eq!(left.expected, text("Plant tree"));
    w.check();
}

#[test]
fn cap_offline_edits__no_duplicates_when_a_list_is_faster_than_the_answer() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Plant tree"))).created[0];
    let create = w.only();
    w.send(create.id);
    // The list does not include our mark, so the task comes in as a stranger.
    let mut listed = task("T9", 20);
    listed.title = Some("Plant tree".into());
    w.fetch(&listed);
    let stranger = w.id("T9");
    assert_ne!(stranger, id);
    let mut child = task("T10", 20);
    child.super_task_ids = Some(vec!["T9".into()]);
    w.fetch(&child);
    w.edit(Edit::SetImportance(stranger, Importance::High));

    let changes = w.confirm(create.id, Confirmed::Task(&listed));
    assert_eq!(w.id("T9"), id);
    assert!(w.see(stranger).is_none());
    assert!(changes.tasks.tasks.contains(&stranger));
    assert_eq!(w.show("T10").parents, [id]);
    assert_eq!(w.only().edit, Edit::SetImportance(id, Importance::High));
    assert_eq!(w.see(id).unwrap().importance, Importance::High);
    w.check();
}

#[test]
fn deleting_an_unsent_task_leaves_nothing_to_send_and_can_be_undone() {
    let mut w = World::with_tasks(1);
    let parent = w.edit(Edit::CreateTask(new_task(&w, "Shed"))).created[0];
    let mut child = new_task(&w, "Roof");
    (child.folder, child.parent) = (None, Some(parent));
    let child = w.edit(Edit::CreateTask(child)).created[0];
    w.edit(Edit::AddComment { task: parent, markup: "Soon".into(), reply_to: None });
    w.edit(Edit::AddParent(w.id("T1"), parent));
    let before = w.store.view().detail(parent).unwrap();

    let deleted = w.edit(Edit::DeleteTask(parent));
    assert!(w.unsettled().is_empty());
    assert!(w.see(parent).is_none() && w.see(child).is_none());
    assert!(w.show("T1").parents.is_empty());
    w.check();

    w.undo(&deleted);
    assert_eq!(w.store.view().detail(parent).unwrap(), before);
    assert_eq!(w.unsettled().len(), 4);
    w.check();
}

#[test]
fn a_deleted_task_can_be_restored_before_or_while_it_is_sent() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Shed"))).created[0];
    w.edit(Edit::AddComment { task: id, markup: "Soon".into(), reply_to: None });
    let deleted = w.edit(Edit::DeleteTask(id));
    let restored = w.edit(Edit::RestoreTask(id));
    assert_eq!(w.unsettled().len(), 2);
    assert_eq!(w.store.view().detail(id).unwrap().unwrap().comments.len(), 1);
    let undone = w.undo(&restored);
    assert!(w.see(id).is_none());
    assert!(w.unsettled().is_empty());
    w.undo(&undone);
    assert_eq!(w.unsettled().len(), 2);
    w.undo(&deleted);
    assert_eq!(w.unsettled().len(), 2, "the delete was taken back already");
    w.check();

    let create = w.unsettled()[0].id;
    w.send(create);
    w.edit(Edit::DeleteTask(id));
    assert_eq!(w.unsettled().len(), 3);
    w.edit(Edit::RestoreTask(id));
    assert_eq!(w.unsettled().len(), 2, "the request on its way creates it");
    w.confirm(create, Confirmed::Task(&task("T9", 20)));
    assert_eq!(w.id("T9"), id);
    assert_eq!(w.unsettled().len(), 1);
    w.check();
}

#[test]
fn undoing_a_create_and_redoing_it_keeps_the_id() {
    let mut w = World::with_tasks(0);
    let created = w.edit(Edit::CreateTask(new_task(&w, "Shed")));
    let id = created.created[0];
    w.edit(Edit::SetTitle(id, "Big shed".into()));
    let undone = w.undo(&created);
    assert!(w.see(id).is_none());
    assert!(w.unsettled().is_empty());
    let redone = w.undo(&undone);
    assert_eq!(redone.created, [id]);
    assert_eq!(w.see(id).unwrap().title, "Big shed");
    assert!(matches!(
        w.store.undo(undone.undo, w.now),
        Err(StoreError::Invalid(message)) if message.contains("already undone")
    ));
    w.check();
}

#[test]
fn cap_undo__sent_edit_is_reversed() {
    let mut w = World::with_tasks(1);
    let receipt = w.rename("T1", "Oak");
    let mut answer = task("T1", 20);
    answer.title = Some("Oak".into());
    w.push_task(&answer);
    assert_eq!(w.show("T1").sync, SyncState::Synced);

    let undone = w.undo(&receipt);
    assert_eq!(w.title("T1"), "Task T1");
    let reverse = w.only();
    assert_eq!((&reverse.expected, &reverse.wanted), (&text("Oak"), &text("Task T1")));

    // Undoing the undo before it is sent leaves nothing to do.
    w.undo(&undone);
    assert_eq!(w.title("T1"), "Oak");
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn cap_undo__batch_is_reverted_together() {
    let mut w = World::with_tasks(3);
    let ids = [w.id("T1"), w.id("T2"), w.id("T3")];
    let done = w.status("Done");
    let before = ids.map(|id| w.see(id).unwrap());
    let batch = EditBatch {
        label: "Complete 3 tasks".into(),
        edits: ids.iter().map(|id| Edit::SetStatus(*id, done)).collect(),
    };
    let (receipt, changes) = w.store.submit(&batch, w.now).unwrap();
    assert_eq!(changes.tasks.tasks, ids);
    assert!(w.show("T1").completed.is_some());
    let first = w.sendable()[0].id;
    w.send(first);
    w.undo(&receipt);
    assert_eq!(w.show("T2"), before[1]);
    assert_eq!(w.show("T3"), before[2]);
    assert_eq!(w.show("T1").status, before[0].status);
    assert_eq!(w.unsettled().len(), 2, "the one on its way and its reversal");
    w.check();
}

#[test]
fn a_batch_is_stored_whole_or_not_at_all() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let batch = EditBatch {
        label: "Broken".into(),
        edits: vec![Edit::SetTitle(id, "Oak".into()), Edit::SetTitle(id, "  ".into())],
    };
    let now = w.now;
    assert!(matches!(w.store.submit(&batch, now), Err(StoreError::Invalid(_))));
    // Even if the caller goes on after the error.
    let result = w.store.write(|tx| {
        assert!(tx.enqueue(&batch, now).is_err());
        Ok(())
    });
    assert!(matches!(result, Err(StoreError::Poisoned)));
    assert_eq!(w.title("T1"), "Task T1");
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn edits_that_make_no_sense_are_refused() {
    let mut w = World::with_tasks(2);
    let (a, b) = (w.id("T1"), w.id("T2"));
    let mut refused = |edit: Edit| match w.try_edit(edit) {
        Err(StoreError::Invalid(message)) => message,
        other => panic!("{other:?}"),
    };
    refused(Edit::AddParent(a, a));
    refused(Edit::AddLink { predecessor: a, successor: a, kind: LinkKind::FinishToStart, lag: 0 });
    refused(Edit::AddComment { task: a, markup: " ".into(), reply_to: None });
    w.edit(Edit::AddParent(a, b));
    assert!(matches!(w.try_edit(Edit::AddParent(b, a)), Err(StoreError::Invalid(_))));
    let sum = w.field("Sum");
    let edit = Edit::SetField(a, sum, Some(FieldValue::Number("1".into())));
    assert!(matches!(w.try_edit(edit), Err(StoreError::Invalid(_))), "calculated by Wrike");
    let gone = Edit::SetTitle(TaskId(9999), "x".into());
    assert!(matches!(w.try_edit(gone), Err(StoreError::NotFound)));
}

#[test]
fn cap_offline_edits__conflict_offers_both_values() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let id = w.only().id;
    let mut newer = task("T1", 20);
    newer.title = Some("Elm".into());
    w.fetch(&newer);
    let (_, changes) = w.store.write(|tx| tx.set_aside(&[id], &Trouble::Conflict)).unwrap();
    assert_eq!((changes.attention, changes.pending), (Some(1), Some(0)));
    let shown = w.show("T1");
    assert_eq!((shown.title.as_str(), shown.sync), ("Elm", SyncState::NeedsAttention));
    let items = w.store.view().attention().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!((items[0].id, items[0].task_title.as_str()), (id, "Elm"));
    assert_eq!(items[0].problem, Problem::Conflict { mine: "Oak".into(), theirs: "Elm".into() });
    assert!(w.sendable().is_empty());

    w.store.write(|tx| tx.resolve(id, Resolution::UseMine)).unwrap();
    assert_eq!(w.title("T1"), "Oak");
    assert_eq!(w.only().expected, text("Elm"), "the user has now seen it");

    w.store.write(|tx| tx.set_aside(&[id], &Trouble::Conflict)).unwrap();
    w.store.write(|tx| tx.resolve(id, Resolution::Discard)).unwrap();
    assert_eq!(w.title("T1"), "Elm");
    assert!(w.unsettled().is_empty());
    w.check();
}

/// The user wants to keep the title of a colleague. That is no permission to replace it with another
/// edit that waits.
#[test]
fn dropping_an_edit_does_not_let_a_later_one_replace_what_the_user_wants_to_keep() {
    let mut w = World::with_tasks(1);
    let theirs = |w: &mut World, title: &str, at: i64| {
        let mut newer = task("T1", at);
        newer.title = Some(title.into());
        w.fetch(&newer);
    };
    w.rename("T1", "Oak");
    let first = w.only().id;
    theirs(&mut w, "Elm", 20);
    w.store.write(|tx| tx.set_aside(&[first], &Trouble::Conflict)).unwrap();
    w.rename("T1", "Beech");
    theirs(&mut w, "Birch", 30);
    w.store.write(|tx| tx.resolve(first, Resolution::Discard)).unwrap();
    assert_eq!(w.only().expected, text("Elm"), "the user has not compared it with Birch");
    w.check();
}

#[test]
fn a_refused_edit_leaves_the_view_and_later_ones_go_on() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let first = w.only().id;
    w.send(first);
    let second = w.rename("T1", "Elm");
    let why = Trouble::Rejected("You may not rename this task.".into());
    w.store.write(|tx| tx.set_aside(&[first], &why)).unwrap();
    assert_eq!(w.title("T1"), "Elm");
    let sendable = w.sendable();
    assert_eq!(sendable.len(), 1);
    assert_eq!(sendable[0].expected, text("Task T1"));
    w.undo(&second);
    assert_eq!(w.title("T1"), "Task T1", "not back to the value that was refused");
    let items = w.store.view().attention().unwrap();
    assert_eq!(
        items[0].problem,
        Problem::Rejected { message: "You may not rename this task.".into() }
    );
    w.check();
}

/// Wrike did not show the task for long, so nobody knows if the first edit has arrived. Meanwhile a
/// colleague has changed the same thing. The user has not seen that, so nothing replaces it unasked.
#[test]
fn an_edit_that_failed_does_not_let_a_later_one_replace_what_the_user_has_not_seen() {
    for deletes in [false, true] {
        let mut w = World::with_tasks(1);
        w.rename("T1", "Oak");
        let first = w.only().id;
        w.send(first);
        w.store.write(|tx| tx.mark_uncertain(&[first])).unwrap();
        if deletes {
            w.edit(Edit::DeleteTask(w.id("T1")));
        } else {
            w.rename("T1", "Beech");
        }
        let mut newer = task("T1", 20);
        newer.title = Some("Elm".into());
        w.fetch(&newer);
        let why = Trouble::Rejected("It may have arrived.".into());
        w.store.write(|tx| tx.set_aside(&[first], &why)).unwrap();
        let later = w.unsettled().into_iter().find(|edit| edit.id != first).unwrap();
        let view = w.store.view();
        if deletes {
            let changes = view.changes_since_seen(later.id).unwrap().unwrap();
            assert!(
                changes.contains(&(store::Slot::Title, text("Oak"), text("Elm"))),
                "{changes:?}"
            );
        } else {
            assert_eq!(later.expected, text("Oak"), "the user has not compared it with Elm");
        }
        w.check();
    }
}

#[test]
fn a_refused_create_stays_as_a_draft() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Shed"))).created[0];
    let create = w.only().id;
    w.send(create);
    let why = Trouble::Rejected("No access to the folder.".into());
    w.store.write(|tx| tx.set_aside(&[create], &why)).unwrap();
    assert_eq!(w.see(id).unwrap().sync, SyncState::NeedsAttention);
    w.edit(Edit::SetTitle(id, "Small shed".into()));
    assert_eq!(w.see(id).unwrap().title, "Small shed");
    w.store.write(|tx| tx.resolve(create, Resolution::UseMine)).unwrap();
    assert!(matches!(&w.sendable()[0].edit, Edit::CreateTask(new) if new.title == "Small shed"));
    w.check();

    w.store.write(|tx| tx.set_aside(&[create], &why)).unwrap();
    w.store.write(|tx| tx.resolve(create, Resolution::Discard)).unwrap();
    assert!(w.see(id).is_none());
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn an_edit_of_a_deleted_task_can_bring_it_back() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.rename("T1", "Oak");
    let mut deleted = task("T1", 20);
    deleted.scope = Some(api::wire::ItemScope::RbTask);
    deleted.parent_ids = Some(vec!["BIN".into()]);
    w.fetch(&deleted);
    assert!(w.see(id).is_none());
    let edit = w.only().id;
    w.store.write(|tx| tx.set_aside(&[edit], &Trouble::TaskGone)).unwrap();
    let items = w.store.view().attention().unwrap();
    assert_eq!((&items[0].problem, items[0].task_title.as_str()), (&Problem::TaskGone, "Task T1"));

    w.store.write(|tx| tx.resolve(edit, Resolution::UseMine)).unwrap();
    let shown = w.see(id).unwrap();
    assert_eq!((shown.title.as_str(), shown.folders), ("Oak", vec![w.folder("YARD")]));
    let kinds: Vec<_> = w.unsettled().into_iter().map(|i| i.edit).collect();
    assert!(kinds.contains(&Edit::RestoreTask(id)));
    w.check();
}

#[test]
fn comments_can_be_answered_changed_and_doubted() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.edit(Edit::AddComment { task: id, markup: "First".into(), reply_to: None });
    let first = w.store.view().detail(id).unwrap().unwrap().comments[0].clone();
    assert_eq!(first.author, Some(w.person("Ada")));
    w.edit(Edit::ChangeComment { comment: first.id, markup: "Better".into() });
    w.edit(Edit::AddComment { task: id, markup: "Reply".into(), reply_to: Some(first.id) });
    assert_eq!(w.unsettled().len(), 2);
    let sendable = w.sendable();
    assert_eq!(sendable.len(), 1, "the answer waits for the comment");
    assert!(matches!(&sendable[0].edit, Edit::AddComment { markup, .. } if markup == "Better"));

    let asked = sendable[0].id;
    w.send(asked);
    w.store.write(|tx| tx.mark_uncertain(&[asked])).unwrap();
    w.store.write(|tx| tx.set_aside(&[asked], &Trouble::MaybeSent)).unwrap();
    let detail = w.store.view().detail(id).unwrap().unwrap();
    assert_eq!(detail.comments[0].sync, SyncState::NeedsAttention, "the text stays visible");
    assert_eq!(w.store.view().attention().unwrap()[0].problem, Problem::MaybeSent);

    w.store.write(|tx| tx.resolve(asked, Resolution::UseMine)).unwrap();
    w.send(asked);
    w.confirm(asked, Confirmed::Comment(&comment("C1", "T1", "Better", 30)));
    let reply = w.sendable();
    assert_eq!(reply.len(), 1);
    let view = w.store.view();
    assert_eq!(view.remote_id(Entity::Comment(first.id)).unwrap(), Some("C1".into()));
    w.check();
}

#[test]
fn links_can_be_added_changed_and_removed_offline() {
    let mut w = World::new();
    for (id, from) in [("T1", 2), ("T2", 4)] {
        let mut told = task(id, 10);
        told.dates = Some(planned(day(3, from), day(3, from + 1)));
        w.fetch(&told);
    }
    let (a, b) = (w.id("T1"), w.id("T2"));
    let add = Edit::AddLink { predecessor: a, successor: b, kind: LinkKind::FinishToStart, lag: 0 };
    let (added, changes) = w.try_edit(add.clone()).unwrap();
    assert_eq!(changes.tasks.tasks, [a, b]);
    let shown = w.store.view().detail(a).unwrap().unwrap().links[0].clone();
    assert_eq!(shown.1.id, b);
    assert!(matches!(w.try_edit(add), Err(StoreError::Invalid(_))), "already linked");
    let link_id = shown.0.id;
    w.edit(Edit::ChangeLink { link: link_id, kind: LinkKind::StartToStart, lag: 480 });
    assert!(matches!(w.only().edit, Edit::AddLink { kind: LinkKind::StartToStart, lag: 480, .. }));
    let removed = w.edit(Edit::RemoveLink(link_id));
    assert!(w.unsettled().is_empty());
    w.undo(&removed);
    let intent = w.only().id;
    w.send(intent);
    let mut answer = link("L1", "T1", "T2");
    answer.relation_type = Some(api::wire::RelationType::StartToStart);
    answer.lag_time = Some(480);
    w.confirm(intent, Confirmed::Link(&answer));
    assert_eq!(w.show("T1").sync, SyncState::Synced);
    w.check();

    w.undo(&added);
    assert!(w.store.view().detail(a).unwrap().unwrap().links.is_empty());
    let intent = w.only();
    assert_eq!(intent.edit, Edit::RemoveLink(link_id));
    w.send(intent.id);
    w.confirm(intent.id, Confirmed::Removed);
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn a_task_can_be_moved_in_the_manual_order() {
    let mut w = World::with_tasks(4);
    let ids = ["T1", "T2", "T3", "T4"].map(|t| w.id(t));
    let order = |w: &World| {
        let mut tasks = ids.map(|id| w.see(id).unwrap());
        tasks.sort_by(|a, b| b.rank.cmp(&a.rank));
        tasks.map(|t| t.title.trim_start_matches("Task ").to_owned()).join(" ")
    };
    assert_eq!(order(&w), "T4 T3 T2 T1");
    let moved = w.edit(Edit::MoveNextTo { task: ids[0], anchor: ids[2], side: Side::Above });
    assert_eq!(order(&w), "T4 T1 T3 T2");
    w.edit(Edit::MoveNextTo { task: ids[3], anchor: ids[2], side: Side::Above });
    assert_eq!(order(&w), "T1 T4 T3 T2");
    w.edit(Edit::MoveNextTo { task: ids[3], anchor: ids[1], side: Side::Below });
    assert_eq!(order(&w), "T1 T3 T2 T4");
    w.undo(&moved);
    assert_eq!(order(&w), "T3 T2 T1 T4");
    w.check();
}

#[test]
fn undoing_a_sent_move_returns_it_to_its_neighbor() {
    let mut w = World::with_tasks(3);
    let ids = ["T1", "T2", "T3"].map(|t| w.id(t));
    let moved = w.edit(Edit::MoveNextTo { task: ids[1], anchor: ids[2], side: Side::Above });
    let mut answer = task("T2", 20);
    answer.priority = Some("00000009".into());
    w.push_task(&answer);
    w.undo(&moved);
    assert_eq!(w.only().edit, Edit::MoveNextTo { task: ids[1], anchor: ids[0], side: Side::Above });
    w.check();
}

#[test]
fn an_edit_waits_for_its_time_and_for_earlier_ones() {
    let mut w = World::with_tasks(2);
    w.rename("T1", "Oak");
    let first = w.only().id;
    w.edit(Edit::SetImportance(w.id("T1"), Importance::High));
    w.rename("T2", "Elm");
    assert_eq!(w.sendable().len(), 3, "edits of one task can share a request");
    w.send(first);
    assert_eq!(w.sendable().len(), 1);
    let later = w.now + jiff::SignedDuration::from_secs(60);
    w.store.write(|tx| tx.requeue(&[first], Some(later), false)).unwrap();
    assert_eq!(w.sendable().len(), 1, "order within the task is kept");
    let all = w.store.view().sendable(later).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].attempts, 0, "being told to slow down is not a failed attempt");
    let wrong = w.store.write(|tx| tx.mark_uncertain(&[first]));
    assert!(matches!(wrong, Err(StoreError::WrongState { from: "queued", .. })));
}

#[test]
fn files_are_shown_before_they_are_sent() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.edit(Edit::AddAttachment { task: id, path: "/tmp/plan.pdf".into() });
    assert_eq!(w.show("T1").attachment_count, 1);
    let detail = w.store.view().detail(id).unwrap().unwrap();
    assert_eq!(detail.attachments[0].name, "plan.pdf");
    w.rename("T1", "Oak");
    let uploads = w.store.view().uploads().unwrap();
    assert!(matches!(&uploads[..], [one] if matches!(one.edit, Edit::AddAttachment { .. })));
    let intent = uploads[0].id;
    w.send(intent);
    let answer = api::wire::Attachment {
        id: "F1".into(),
        name: Some("plan.pdf".into()),
        size: Some(12),
        created_date: Some(at(30)),
        ..Default::default()
    };
    w.confirm(intent, Confirmed::Attachment(&answer));
    assert!(w.store.view().uploads().unwrap().is_empty());
    assert_eq!(w.show("T1").attachment_count, 1);
    assert_eq!(w.store.view().to_refetch().unwrap(), [(id, "T1".into())]);
    w.check();
}

#[test]
fn old_history_can_be_forgotten_but_nothing_unsettled() {
    let mut w = World::with_tasks(2);
    let old = w.rename("T1", "Oak");
    let mut answer = task("T1", 20);
    answer.title = Some("Oak".into());
    w.push_task(&answer);
    let waiting = w.rename("T2", "Elm");
    let later = w.now + jiff::SignedDuration::from_hours(1);
    w.store.write(|tx| tx.prune_history(later)).unwrap();
    assert!(matches!(w.store.undo(old.undo, later), Err(StoreError::NotFound)));
    w.undo(&waiting);
    assert_eq!(w.title("T2"), "Task T2");
    w.check();
}

#[test]
fn clearing_something_while_its_create_is_on_its_way_is_not_lost() {
    let mut w = World::with_tasks(0);
    let ben = w.person("Ben");
    let new = NewTask {
        assignees: vec![ben],
        importance: Importance::High,
        description: "Bring a ladder".into(),
        schedule: Schedule::Milestone { due: day(3, 2) },
        ..new_task(&w, "Shed")
    };
    let id = w.edit(Edit::CreateTask(new)).created[0];
    let create = w.only().id;
    w.send(create);
    // Each of these is what an empty task has, but not what this request creates.
    w.edit(Edit::RemoveAssignee(id, ben));
    w.edit(Edit::SetImportance(id, Importance::Normal));
    w.edit(Edit::SetDescription(id, String::new()));
    w.edit(Edit::SetSchedule(id, Schedule::UNSCHEDULED));
    assert_eq!(w.unsettled().len(), 5);

    let mut answer = task("T9", 20);
    answer.responsible_ids = Some(vec!["BEN".into()]);
    answer.importance = Some("High".into());
    answer.description = Some("Bring a ladder".into());
    w.confirm(create, Confirmed::Task(&answer));
    let shown = w.see(id).unwrap();
    assert_eq!((shown.assignees, shown.importance), (vec![], Importance::Normal));
    assert_eq!(w.store.view().detail(id).unwrap().unwrap().description, "");
    assert_eq!(w.sendable().len(), 4);
    w.check();
}

#[test]
fn clearing_something_on_a_task_that_is_being_restored_is_not_lost() {
    let mut w = World::with_tasks(0);
    let mut told = task("T1", 10);
    told.responsible_ids = Some(vec!["BEN".into()]);
    w.fetch(&told);
    let (id, ben) = (w.id("T1"), w.person("Ben"));
    told.updated_date = Some(at(20));
    told.scope = Some(api::wire::ItemScope::RbTask);
    w.fetch(&told);
    w.edit(Edit::RestoreTask(id));
    w.edit(Edit::RemoveAssignee(id, ben));
    assert!(w.see(id).unwrap().assignees.is_empty());
    assert_eq!(w.unsettled().len(), 2);
    w.check();
}

#[test]
fn an_edit_that_brings_its_task_back_goes_after_the_restore_and_does_not_conflict() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.edit(Edit::AddComment { task: id, markup: "Soon".into(), reply_to: None });
    w.rename("T1", "Oak");
    let mut deleted = task("T1", 20);
    deleted.scope = Some(api::wire::ItemScope::RbTask);
    w.fetch(&deleted);
    let edits: Vec<_> = w.unsettled().iter().map(|i| i.id).collect();
    w.store.write(|tx| tx.set_aside(&edits, &Trouble::TaskGone)).unwrap();
    for edit in &edits {
        w.store.write(|tx| tx.resolve(*edit, Resolution::UseMine)).unwrap();
    }
    let first = w.sendable();
    assert_eq!(first.len(), 1, "{first:#?}");
    assert_eq!(first[0].edit, Edit::RestoreTask(id));
    w.send(first[0].id);
    assert!(w.sendable().is_empty());
    w.confirm(first[0].id, Confirmed::Task(&task("T1", 30)));
    assert_eq!(w.sendable().len(), 2);
    let title = w.store.view().intent(edits[1]).unwrap();
    assert_eq!(title.expected, w.store.view().current_value(edits[1]).unwrap());
    w.check();
}

#[test]
fn deleting_a_doubtful_comment_and_taking_that_back_does_not_send_it_again() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.edit(Edit::AddComment { task: id, markup: "Soon".into(), reply_to: None });
    let comment = w.store.view().detail(id).unwrap().unwrap().comments[0].id;
    let edit = w.only().id;
    w.send(edit);
    w.store.write(|tx| tx.mark_uncertain(&[edit])).unwrap();
    w.store.write(|tx| tx.set_aside(&[edit], &Trouble::MaybeSent)).unwrap();
    let deleted = w.edit(Edit::DeleteComment(comment));
    assert!(w.unsettled().is_empty());
    w.undo(&deleted);
    assert!(w.sendable().is_empty(), "it could notify people twice");
    assert_eq!(w.only().state, IntentState::Failed);
    assert_eq!(w.store.view().attention().unwrap()[0].problem, Problem::MaybeSent);
    w.check();
}

#[test]
fn undoing_a_sent_edit_keeps_a_later_one_of_the_same_field() {
    for (sent, later_sent) in [(false, false), (true, false), (true, true)] {
        let mut w = World::with_tasks(1);
        let answer = |title: &str, second| {
            let mut answer = task("T1", second);
            answer.title = Some(title.into());
            answer
        };
        let first = w.rename("T1", "Oak");
        let edit = w.only().id;
        w.send(edit);
        if sent {
            w.confirm(edit, Confirmed::Task(&answer("Oak", 20)));
        }
        let second = w.rename("T1", "Elm");
        if later_sent {
            w.push_task(&answer("Elm", 30));
        }
        w.undo(&first);
        assert_eq!(w.title("T1"), "Elm", "{sent} {later_sent}");
        w.undo(&second);
        assert_eq!(w.title("T1"), "Task T1", "{sent} {later_sent}");
        w.check();
    }
}

/// Wrike's answer to a rename of T1.
fn renamed(title: &str, second: i64) -> api::wire::Task {
    let mut answer = task("T1", second);
    answer.title = Some(title.into());
    answer
}

#[test]
fn undoing_an_unneeded_edit_below_one_on_its_way_keeps_the_newest() {
    for undo_before_answer in [true, false] {
        let mut w = World::with_tasks(1);
        let first = w.rename("T1", "Oak");
        // Wrike has this title already, so it is never sent.
        let back = w.rename("T1", "Task T1");
        let last = w.rename("T1", "Elm");
        let id = w.only().id;
        w.send(id);
        if undo_before_answer {
            w.undo(&back);
            assert_eq!(w.title("T1"), "Elm");
        }
        w.confirm(id, Confirmed::Task(&renamed("Elm", 20)));
        if !undo_before_answer {
            w.undo(&back);
        }
        assert_eq!(w.title("T1"), "Elm");
        assert!(w.unsettled().is_empty(), "the first title must not overwrite the last");
        w.undo(&last);
        assert_eq!(w.title("T1"), "Oak");
        w.undo(&first);
        assert_eq!(w.title("T1"), "Task T1");
        w.check();
    }
}

#[test]
fn undoing_an_older_edit_with_the_same_value_keeps_the_newer_one() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    w.push_task(&renamed("Oak", 20));
    let second = w.rename("T1", "Elm");
    let third = w.rename("T1", "Oak");
    w.undo(&first);
    assert_eq!(w.title("T1"), "Oak");
    w.undo(&third);
    assert_eq!(w.title("T1"), "Elm");
    w.undo(&second);
    assert_eq!(w.title("T1"), "Task T1");
    w.check();
}

#[test]
fn an_edit_that_stays_returns_after_a_later_one_was_sent_and_undone() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    let back = w.rename("T1", "Task T1");
    let last = w.rename("T1", "Elm");
    w.push_task(&renamed("Elm", 20));
    w.undo(&last);
    w.undo(&back);
    assert_eq!(w.title("T1"), "Oak");
    w.push_task(&renamed("Oak", 30));
    assert_eq!(w.title("T1"), "Oak");
    w.undo(&first);
    assert_eq!(w.title("T1"), "Task T1");
    w.check();
}

#[test]
fn redoing_an_edit_below_a_later_one_makes_undo_return_to_it() {
    for sent in [false, true] {
        let mut w = World::with_tasks(1);
        let first = w.rename("T1", "Oak");
        w.push_task(&renamed("Oak", 20));
        let second = w.rename("T1", "Elm");
        if sent {
            w.push_task(&renamed("Elm", 30));
        }
        let undone = w.undo(&first);
        w.undo(&undone);
        assert_eq!(w.title("T1"), "Elm", "{sent}");
        w.undo(&second);
        assert_eq!(w.title("T1"), "Oak", "{sent}");
        w.check();
    }
}

#[test]
fn undoing_and_redoing_two_edits_works_while_they_are_sent() {
    // The step after which the edit that waits then is sent and answered.
    for sent in 0..4 {
        let mut w = World::with_tasks(1);
        let mut second = 20;
        let mut send = |w: &mut World| {
            if let Some(next) = w.sendable().first() {
                let Edit::SetTitle(_, title) = &next.edit else { panic!("{next:?}") };
                second += 1;
                w.send(next.id);
                w.confirm(next.id, Confirmed::Task(&renamed(title, second)));
            }
        };
        let first = w.rename("T1", "Oak");
        let second = w.rename("T1", "Elm");
        send(&mut w);
        let mut last = vec![first, second];
        let mut undone = Vec::new();
        for (step, title) in ["Oak", "Task T1", "Oak", "Elm"].into_iter().enumerate() {
            let from = if step < 2 { &mut last } else { &mut undone };
            let receipt = from.pop().unwrap();
            let receipt = w.undo(&receipt);
            if step < 2 {
                undone.push(receipt);
            }
            assert_eq!(w.title("T1"), title, "{sent} {step}");
            if step == sent {
                send(&mut w);
            }
            assert_eq!(w.title("T1"), title, "{sent} {step}");
        }
        send(&mut w);
        assert_eq!(w.title("T1"), "Elm");
        assert!(w.unsettled().is_empty());
        w.check();
    }
}

#[test]
fn undoing_the_create_of_a_deleted_task_leaves_nothing_waiting() {
    let mut w = World::with_tasks(1);
    let created = w.edit(Edit::CreateTask(new_task(&w, "Plant tree")));
    let id = created.created[0];
    w.edit(Edit::SetTitle(id, "Water tree".into()));
    w.edit(Edit::MoveNextTo { task: id, anchor: w.id("T1"), side: Side::Above });
    w.edit(Edit::MoveNextTo { task: id, anchor: w.id("T1"), side: Side::Below });
    let deleted = w.edit(Edit::DeleteTask(id));
    let undone = w.undo(&created);
    w.undo(&deleted);
    assert!(w.see(id).is_none());
    assert!(w.unsettled().is_empty());
    w.undo(&undone);
    assert_eq!(w.see(id).unwrap().title, "Water tree");
    w.check();
}

#[test]
fn edits_of_a_task_can_be_undone_after_its_create() {
    let mut w = World::with_tasks(1);
    let created = w.edit(Edit::CreateTask(new_task(&w, "Plant tree")));
    let id = created.created[0];
    w.push_task(&task("T2", 20));
    let high = w.edit(Edit::SetImportance(id, Importance::High));
    let mut answer = task("T2", 30);
    answer.importance = Some(api::wire::Importance::High);
    w.push_task(&answer);
    let normal = w.edit(Edit::SetImportance(id, Importance::Normal));
    let edit = w.only().id;
    w.send(edit);
    for receipt in [created, high, normal] {
        w.undo(&receipt);
        assert!(w.see(id).is_none());
    }
    w.check();
}

#[test]
fn nothing_waits_for_a_task_whose_create_was_undone() {
    let mut w = World::with_tasks(1);
    let ben = w.person("Ben");
    let new = NewTask { assignees: vec![ben], ..new_task(&w, "Plant tree") };
    let created = w.edit(Edit::CreateTask(new));
    let id = created.created[0];
    let removed = w.edit(Edit::RemoveAssignee(id, ben));
    // The request with both was tried once, so undoing one of them needs an edit of its own.
    let create = w.only().id;
    w.send(create);
    w.store.write(|tx| tx.requeue(&[create], None, true)).unwrap();
    w.edit(Edit::AddAssignee(id, ben));
    // Nothing to do, but it is an edit as well.
    let again = w.edit(Edit::AddAssignee(id, ben));
    for receipt in [removed, created, again] {
        w.undo(&receipt);
    }
    assert!(w.see(id).is_none());
    assert!(w.unsettled().is_empty(), "{:#?}", w.unsettled());
    w.check();
}

#[test]
fn undoing_a_delete_brings_an_unsent_task_back_once() {
    let mut w = World::with_tasks(1);
    let created = w.edit(Edit::CreateTask(new_task(&w, "Plant tree")));
    let id = created.created[0];
    // There is nothing to restore, but it is an edit of the same kind.
    w.edit(Edit::RestoreTask(id));
    let deleted = w.edit(Edit::DeleteTask(id));
    w.undo(&deleted);
    assert_eq!(w.only().edit, Edit::CreateTask(new_task(&w, "Plant tree")));
    w.undo(&created);
    assert!(w.see(id).is_none());
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn an_undo_never_waits_beside_the_edit_it_reverses() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    let id = w.only().id;
    w.send(id);
    w.undo(&first);
    let again = w.rename("T1", "Oak");
    // Wrike did not take the first title, so both would wait now, and could be sent in any order.
    w.store.write(|tx| tx.requeue(&[id], None, true)).unwrap();
    w.undo(&again);
    assert_eq!(w.title("T1"), "Task T1");
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn an_edit_that_comes_back_stays_below_later_ones_that_were_not_needed() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let id = w.only().id;
    w.send(id);
    w.rename("T1", "Task T1");
    // The request on its way sets this already.
    let again = w.rename("T1", "Oak");
    // Now it is tried again, together with the last edit.
    w.store.write(|tx| tx.requeue(&[id], None, true)).unwrap();
    let last = w.rename("T1", "Task T1");
    w.undo(&last);
    assert_eq!(w.title("T1"), "Oak");
    w.undo(&again);
    assert_eq!(w.title("T1"), "Task T1");
    w.check();
}

#[test]
fn an_edit_that_was_not_needed_is_sent_when_the_one_that_did_the_same_goes() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    let id = w.only().id;
    w.send(id);
    let second = w.rename("T1", "Elm");
    let third = w.rename("T1", "Oak");
    w.store.write(|tx| tx.requeue(&[id], None, true)).unwrap();
    // Back to what Wrike has, so nothing is left to send.
    let last = w.rename("T1", "Task T1");
    assert!(w.unsettled().is_empty());
    w.undo(&last);
    assert_eq!(w.title("T1"), "Oak");
    // It is the third edit itself, not one that reverses the last.
    assert_eq!(w.only().id, EditId(id.0 + 2));
    for receipt in [first, second, third] {
        w.undo(&receipt);
    }
    assert_eq!(w.title("T1"), "Task T1");
    assert!(w.unsettled().is_empty());
    w.check();
}

#[test]
fn a_task_is_deleted_after_its_other_edits() {
    let mut w = World::with_tasks(2);
    let (id, parent) = (w.id("T1"), w.id("T2"));
    w.edit(Edit::AddParent(id, parent));
    w.edit(Edit::DeleteTask(id));
    let ready: Vec<_> = w.sendable().into_iter().map(|i| i.edit).collect();
    assert_eq!(ready, [Edit::AddParent(id, parent)]);
    let first = w.sendable()[0].id;
    w.send(first);
    assert!(w.sendable().is_empty());
    let mut answer = task("T1", 20);
    answer.super_task_ids = Some(vec!["T2".into()]);
    w.confirm(first, Confirmed::Task(&answer));
    assert_eq!(w.only().edit, Edit::DeleteTask(id));
    assert_eq!(w.sendable().len(), 1);
    w.check();
}

#[test]
fn a_new_task_can_leave_its_folder_and_its_parent_before_it_is_sent() {
    for tried in [false, true] {
        let mut w = World::with_tasks(1);
        let parent = w.id("T1");
        let new = NewTask { parent: Some(parent), ..new_task(&w, "Plant tree") };
        let folder = new.folder.unwrap();
        let id = w.edit(Edit::CreateTask(new)).created[0];
        let create = w.only().id;
        if tried {
            w.send(create);
        }
        let edits = [Edit::RemoveFolder(id, folder), Edit::RemoveParent(id, parent)];
        for edit in edits.clone() {
            w.edit(edit);
        }
        if tried {
            w.store.write(|tx| tx.requeue(&[create], None, true)).unwrap();
        }
        let seen = w.see(id).unwrap();
        assert!(seen.folders.is_empty() && seen.parents.is_empty());
        w.send(create);
        let mut answer = task("T2", 20);
        answer.super_task_ids = Some(vec!["T1".into()]);
        w.confirm(create, Confirmed::Task(&answer));
        let left: Vec<_> = w.sendable().into_iter().map(|i| i.edit).collect();
        assert_eq!(left, edits);
        w.check();
    }
}

#[test]
fn a_new_task_that_returns_to_its_folder_needs_no_edit() {
    let mut w = World::with_tasks(1);
    let new = new_task(&w, "Plant tree");
    let folder = new.folder.unwrap();
    let id = w.edit(Edit::CreateTask(new)).created[0];
    w.edit(Edit::RemoveFolder(id, folder));
    w.edit(Edit::AddFolder(id, folder));
    assert_eq!(w.see(id).unwrap().folders, [folder]);
    assert!(matches!(w.only().edit, Edit::CreateTask(_)));
    w.check();
}

#[test]
fn undoing_and_redoing_many_times_forgets_no_earlier_undo() {
    let mut w = World::with_tasks(1);
    let first = w.rename("T1", "Oak");
    let second = w.rename("T1", "Elm");
    w.push_task(&renamed("Elm", 20));
    let undone = w.undo(&second);
    assert_eq!(w.title("T1"), "Oak");
    let redone = w.undo(&undone);
    assert_eq!(w.title("T1"), "Elm");
    w.undo(&first);
    assert_eq!(w.title("T1"), "Elm");
    let undone = w.undo(&redone);
    assert_eq!(w.title("T1"), "Task T1", "both are undone");
    let redone = w.undo(&undone);
    assert_eq!(w.title("T1"), "Elm");
    w.undo(&redone);
    assert_eq!(w.title("T1"), "Task T1");
    w.check();
}

#[test]
fn deleting_a_task_reports_the_other_end_of_an_unsent_link() {
    let mut w = World::with_tasks(2);
    for remote in ["T1", "T2"] {
        let mut told = task(remote, 20);
        told.dates = Some(planned(day(3, 2), day(3, 3)));
        w.fetch(&told);
    }
    let (from, to) = (w.id("T1"), w.id("T2"));
    let (kind, lag) = (LinkKind::FinishToStart, 0);
    w.edit(Edit::AddLink { predecessor: from, successor: to, kind, lag });
    let (deleted, changes) = w.try_edit(Edit::DeleteTask(to)).unwrap();
    assert_eq!(changes.tasks.tasks, [from, to]);
    assert!(w.store.view().detail(from).unwrap().unwrap().links.is_empty());
    let (_, changes) = w.store.undo(deleted.undo, w.now).unwrap();
    assert_eq!(changes.tasks.tasks, [from, to]);
    assert_eq!(w.store.view().detail(from).unwrap().unwrap().links.len(), 1);
    w.check();
}

#[test]
fn undoing_edits_of_one_field_from_the_last_to_the_first_still_works() {
    let mut w = World::with_tasks(1);
    let mut receipts = Vec::new();
    for (n, title) in ["Oak", "Elm", "Ash"].into_iter().enumerate() {
        receipts.push(w.rename("T1", title));
        let mut answer = task("T1", 20 + i64::try_from(n).unwrap());
        answer.title = Some(title.into());
        w.push_task(&answer);
    }
    for (receipt, title) in receipts.iter().rev().zip(["Elm", "Oak", "Task T1"]) {
        w.undo(receipt);
        assert_eq!(w.title("T1"), title);
    }
    w.check();
}

#[test]
fn undoing_a_move_whose_neighbor_is_gone_still_moves_the_task_back() {
    let mut w = World::with_tasks(4);
    let ids = ["T1", "T2", "T3", "T4"].map(|t| w.id(t));
    let moved = w.edit(Edit::MoveNextTo { task: ids[1], anchor: ids[3], side: Side::Above });
    let mut answer = task("T2", 20);
    answer.priority = Some("00000009".into());
    w.push_task(&answer);
    // It was directly above T1.
    let mut deleted = task("T1", 30);
    deleted.scope = Some(api::wire::ItemScope::RbTask);
    w.fetch(&deleted);
    w.undo(&moved);
    assert!(w.show("T2").rank < w.show("T3").rank);
    w.only();
    w.check();
}

/// The user wants a refused edit anyway. If the task is in the recycle bin by then, nothing shows
/// them that a colleague has changed the same thing, so that is still to be asked.
#[test]
fn an_answer_about_a_task_in_the_recycle_bin_does_not_approve_what_nobody_showed() {
    for (is_in_bin, expected) in [(false, "Elm"), (true, "Task T1")] {
        let mut w = World::with_tasks(1);
        w.rename("T1", "Oak");
        let id = w.only().id;
        w.store.write(|tx| tx.set_aside(&[id], &Trouble::Rejected("No.".into()))).unwrap();
        let mut newer = task("T1", 20);
        newer.title = Some("Elm".into());
        w.fetch(&newer);
        if is_in_bin {
            newer.scope = Some(api::wire::ItemScope::RbTask);
            newer.updated_date = Some(at(30));
            w.fetch(&newer);
        }
        w.store.write(|tx| tx.resolve(id, Resolution::UseMine)).unwrap();
        assert_eq!(w.only().expected, Value::Text(expected.into()));
        w.check();
    }
}

#[test]
fn undoing_an_edit_that_won_a_conflict_returns_to_what_wrike_had() {
    let mut w = World::with_tasks(1);
    let receipt = w.rename("T1", "Oak");
    let id = w.only().id;
    let mut newer = task("T1", 20);
    newer.title = Some("Elm".into());
    w.fetch(&newer);
    w.store.write(|tx| tx.set_aside(&[id], &Trouble::Conflict)).unwrap();
    w.store.write(|tx| tx.resolve(id, Resolution::UseMine)).unwrap();
    let mut answer = task("T1", 30);
    answer.title = Some("Oak".into());
    w.push_task(&answer);
    w.undo(&receipt);
    assert_eq!(w.title("T1"), "Elm");
    w.check();
}

#[test]
fn a_change_that_only_the_second_request_carried_is_not_lost_when_the_first_one_arrived() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Plant tree"))).created[0];
    let create = w.only();
    w.send(create.id);
    w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
    w.store.write(|tx| tx.requeue(&[create.id], None, true)).unwrap();
    w.edit(Edit::SetTitle(id, "Plant oak".into()));
    w.edit(Edit::SetImportance(id, Importance::High));
    w.edit(Edit::SetImportance(id, Importance::Low));
    w.send(create.id);
    // The first request did arrive, late, and the second never does.
    let mut late = task("T9", 20);
    late.title = Some("Plant tree".into());
    late.metadata =
        Some(vec![api::wire::Metadata { key: store::MARK_KEY.into(), value: Some(create.mark) }]);
    w.fetch(&late);
    let shown = w.see(id).unwrap();
    assert_eq!((shown.title.as_str(), shown.importance), ("Plant oak", Importance::Low));
    assert_eq!(w.sendable().len(), 2);
    w.check();
}

/// Like above, but a colleague gave the task another title before anybody here knew about it. The
/// user has not seen that one, so it must not look as if they had.
#[test]
fn a_change_of_a_create_that_arrived_unnoticed_does_not_hide_the_title_of_a_colleague() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Plant tree"))).created[0];
    let create = w.only();
    w.send(create.id);
    w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
    w.store.write(|tx| tx.requeue(&[create.id], None, true)).unwrap();
    w.edit(Edit::SetTitle(id, "Plant oak".into()));
    let mut late = task("T9", 20);
    late.title = Some("Plant elm".into());
    late.metadata =
        Some(vec![api::wire::Metadata { key: store::MARK_KEY.into(), value: Some(create.mark) }]);
    w.fetch(&late);
    assert_eq!(w.only().expected, Value::Text("Plant tree".into()));
    w.check();
}

#[test]
fn an_undone_change_of_a_create_that_was_sent_stays_undone() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Plant tree"))).created[0];
    let renamed = w.edit(Edit::SetTitle(id, "Plant oak".into()));
    let create = w.only();
    w.send(create.id);
    w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
    w.store.write(|tx| tx.requeue(&[create.id], None, true)).unwrap();
    w.undo(&renamed);
    assert_eq!(w.see(id).unwrap().title, "Plant tree");
    assert!(matches!(&w.only().edit, Edit::CreateTask(new) if new.title == "Plant tree"));
    let mut late = task("T9", 20);
    late.title = Some("Plant oak".into());
    late.metadata =
        Some(vec![api::wire::Metadata { key: store::MARK_KEY.into(), value: Some(create.mark) }]);
    w.fetch(&late);
    assert_eq!(w.see(id).unwrap().title, "Plant tree");
    w.check();
}

#[test]
fn two_tasks_that_one_create_made_stay_two_tasks() {
    let mut w = World::with_tasks(0);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Shed"))).created[0];
    let create = w.only();
    w.send(create.id);
    w.store.write(|tx| tx.mark_uncertain(&[create.id])).unwrap();
    w.store.write(|tx| tx.requeue(&[create.id], None, true)).unwrap();
    w.send(create.id);
    let marked = |id: &str, second| {
        let mark =
            api::wire::Metadata { key: store::MARK_KEY.into(), value: Some(create.mark.clone()) };
        api::wire::Task { metadata: Some(vec![mark]), ..task(id, second) }
    };
    w.fetch(&marked("T9", 20));
    let mut child = task("T11", 21);
    child.super_task_ids = Some(vec!["T9".into()]);
    w.fetch(&child);
    w.confirm(create.id, Confirmed::Task(&marked("T10", 22)));
    w.fetch(&marked("T9", 23));
    w.fetch(&marked("T10", 24));
    assert_ne!(w.id("T9"), w.id("T10"));
    assert_eq!((w.title("T9").as_str(), w.title("T10").as_str()), ("Task T9", "Task T10"));
    assert_eq!(w.show("T11").parents, [w.id("T9")]);
    assert!([w.id("T9"), w.id("T10")].contains(&id));
    w.check();
}

#[test]
fn a_mark_from_before_a_backup_was_restored_does_not_claim_a_new_task() {
    let mut w = World::with_tasks(0);
    let (live, backup) = (w.dir.path().join("account"), w.dir.path().join("backup"));
    let mut w = {
        w.store.maintain().unwrap();
        std::fs::create_dir(&backup).unwrap();
        for file in ["wrike.sqlite", "wrike.sqlite-wal"] {
            std::fs::copy(live.join(file), backup.join(file)).unwrap();
        }
        w
    };
    w.edit(Edit::CreateTask(new_task(&w, "Shed")));
    let mark = w.only().mark;
    w.store = store::Store::open(&backup).unwrap();
    w.now += jiff::SignedDuration::from_hours(1);
    let id = w.edit(Edit::CreateTask(new_task(&w, "Roof"))).created[0];
    let mut old = task("T9", 20);
    old.title = Some("Shed".into());
    old.metadata =
        Some(vec![api::wire::Metadata { key: store::MARK_KEY.into(), value: Some(mark) }]);
    w.fetch(&old);
    assert_eq!(w.see(id).unwrap().title, "Roof");
    assert!(matches!(w.only().edit, Edit::CreateTask(_)));
    assert_ne!(w.id("T9"), id);
    w.check();
}

#[test]
fn an_older_edit_waits_for_a_newer_one_that_is_on_its_way() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let first = w.only().id;
    w.send(first);
    w.store.write(|tx| tx.set_aside(&[first], &Trouble::Rejected("No.".into()))).unwrap();
    w.rename("T1", "Elm");
    let second = w.sendable()[0].id;
    w.send(second);
    w.store.write(|tx| tx.resolve(first, Resolution::UseMine)).unwrap();
    assert!(w.sendable().is_empty(), "two requests for one field at the same time");
    let mut answer = task("T1", 20);
    answer.title = Some("Elm".into());
    w.confirm(second, Confirmed::Task(&answer));
    assert_eq!(w.sendable().len(), 1);
    w.check();
}

#[test]
fn edits_that_do_not_need_a_refused_create_go_on() {
    let mut w = World::with_tasks(1);
    let parent = w.edit(Edit::CreateTask(new_task(&w, "Shed"))).created[0];
    let create = w.only().id;
    w.edit(Edit::AddParent(w.id("T1"), parent));
    w.rename("T1", "Oak");
    assert_eq!(w.sendable().len(), 1, "in order while the parent can still come");
    w.send(create);
    let why = Trouble::Rejected("No access to the folder.".into());
    w.store.write(|tx| tx.set_aside(&[create], &why)).unwrap();
    let ready: Vec<_> = w.sendable().into_iter().map(|i| i.edit).collect();
    assert_eq!(ready, [Edit::SetTitle(w.id("T1"), "Oak".into())]);
    w.check();
}

fn beside(world: &World, title: &str, anchor: TaskId, side: Side) -> Edit {
    Edit::CreateTask(NewTask { place: Some((anchor, side)), ..new_task(world, title) })
}

/// The place in the create that can be sent first.
fn sent_place(w: &World) -> Option<(TaskId, Side)> {
    match w.sendable().first().map(|intent| &intent.edit) {
        Some(Edit::CreateTask(new)) => new.place,
        other => panic!("not a create: {other:?}"),
    }
}

#[test]
fn a_new_task_shows_where_it_was_typed_before_it_is_sent() {
    let mut w = World::with_tasks(3);
    let ids = ["T1", "T2", "T3"].map(|t| w.id(t));
    let below = w.edit(beside(&w, "Below", ids[1], Side::Below)).created[0];
    let above = w.edit(beside(&w, "Above", ids[1], Side::Above)).created[0];
    let mut order = [ids[0], ids[1], ids[2], below, above];
    order.sort_by_key(|id| std::cmp::Reverse(w.see(*id).unwrap().rank));
    assert_eq!(order, [ids[2], above, ids[1], below, ids[0]]);
    let places: Vec<_> = w.sendable().into_iter().map(|i| i.edit).collect();
    assert!(matches!(&places[0], Edit::CreateTask(n) if n.place == Some((ids[1], Side::Below))));
    assert!(matches!(&places[1], Edit::CreateTask(n) if n.place == Some((ids[1], Side::Above))));
    w.check();
}

#[test]
fn a_new_task_waits_for_its_unsent_neighbor_and_goes_below_it() {
    let mut w = World::with_tasks(1);
    let first = w.edit(Edit::CreateTask(new_task(&w, "First"))).created[0];
    let create = w.only().id;
    w.edit(beside(&w, "Second", first, Side::Below));
    assert_eq!(w.sendable().len(), 1, "the neighbor goes first");
    w.send(create);
    assert!(w.sendable().is_empty(), "its id is not known yet");
    let mut answer = task("T9", 20);
    answer.title = Some("First".into());
    w.confirm(create, Confirmed::Task(&answer));
    assert_eq!(sent_place(&w), Some((first, Side::Below)));
    w.check();
}

#[test]
fn a_new_task_is_sent_without_a_neighbor_that_does_not_come() {
    // Taken back before it was sent.
    let mut w = World::with_tasks(1);
    let receipt = w.edit(Edit::CreateTask(new_task(&w, "First")));
    let second = w.edit(beside(&w, "Second", receipt.created[0], Side::Below)).created[0];
    w.undo(&receipt);
    assert_eq!(w.see(second).unwrap().title, "Second");
    assert_eq!(sent_place(&w), None);
    w.check();

    // Refused by Wrike.
    let mut w = World::with_tasks(1);
    let first = w.edit(Edit::CreateTask(new_task(&w, "First"))).created[0];
    let create = w.only().id;
    w.edit(beside(&w, "Second", first, Side::Below));
    w.send(create);
    let why = Trouble::Rejected("No access to the folder.".into());
    w.store.write(|tx| tx.set_aside(&[create], &why)).unwrap();
    assert_eq!(sent_place(&w), None);
    w.check();

    // Deleted at Wrike in the meantime.
    let mut w = World::with_tasks(2);
    let gone = w.id("T1");
    w.edit(beside(&w, "Second", gone, Side::Below));
    assert_eq!(sent_place(&w), Some((gone, Side::Below)));
    w.edit(Edit::DeleteTask(gone));
    let delete = w.sendable().into_iter().find(|i| i.edit == Edit::DeleteTask(gone)).unwrap().id;
    let mut answer = task("T1", 20);
    answer.scope = Some(api::wire::ItemScope::RbTask);
    w.confirm(delete, Confirmed::Task(&answer));
    assert_eq!(sent_place(&w), None);
    w.check();
}

#[test]
fn a_create_from_before_places_existed_can_still_be_read() {
    let w = World::with_tasks(0);
    let mut stored = serde_json::to_value(Edit::CreateTask(new_task(&w, "Shed"))).unwrap();
    stored["CreateTask"].as_object_mut().unwrap().remove("place");
    let read: Edit = serde_json::from_value(stored).unwrap();
    assert_eq!(read, Edit::CreateTask(new_task(&w, "Shed")));
}

/// Tasks in a row, each two days long and waiting for the one before it.
fn chain(n: usize) -> World {
    let mut w = World::new();
    for i in 1..=n {
        let from = i8::try_from(2 * i).unwrap();
        let mut shown = task(&format!("T{i}"), 10);
        shown.dates = Some(planned(day(3, from), day(3, from + 1)));
        w.fetch(&shown);
    }
    let asked = w.store.next_request();
    let links: Vec<_> =
        (1..n).map(|i| link(&format!("L{i}"), &format!("T{i}"), &format!("T{}", i + 1))).collect();
    w.store.write(|tx| tx.apply_links(&links, asked)).unwrap();
    w
}

fn dates(from: i8) -> Schedule {
    let (start, due) = (day(4, from), day(4, from + 1));
    Schedule::Planned { start, due, duration: 960, work_on_weekends: false }
}

fn submit(w: &mut World, edits: Vec<Edit>) -> model::Receipt {
    w.store.submit(&EditBatch { label: "Move".into(), edits }, w.now).unwrap().0
}

/// Wrike confirms the only move that waits for a task.
fn arrive(w: &mut World, remote: &str, from: i8, second: i64) -> EditId {
    let id = w.id(remote);
    let is_it = |edit: &Edit| matches!(edit, Edit::SetSchedule(task, _) if *task == id);
    let edit = w.unsettled().iter().find(|intent| is_it(&intent.edit)).unwrap().id;
    let mut told = task(remote, second);
    told.dates = Some(planned(day(4, from), day(4, from + 1)));
    w.send(edit);
    w.confirm(edit, Confirmed::Task(&told));
    edit
}

/// The tasks whose dates wait to be sent, in that order.
fn moving(w: &World) -> Vec<TaskId> {
    let moves = w.unsettled().into_iter().filter(|i| matches!(i.edit, Edit::SetSchedule(..)));
    moves.map(|intent| intent.edit.task().unwrap()).collect()
}

/// Also if a task in the middle stays where it is. Everything else keeps its place.
#[test]
fn moves_of_one_action_go_in_the_order_of_the_links() {
    let mut w = chain(4);
    let id = |n: usize| w.id(&format!("T{n}"));
    let (first, second, last) = (id(1), id(2), id(4));
    let edits = vec![
        Edit::SetSchedule(last, dates(20)),
        Edit::SetTitle(last, "Last".into()),
        Edit::SetSchedule(second, dates(10)),
        Edit::SetSchedule(first, dates(6)),
    ];
    let receipt = submit(&mut w, edits);
    assert_eq!(moving(&w), [first, second, last]);
    assert!(matches!(w.unsettled()[1].edit, Edit::SetTitle(..)));
    // What Wrike already has goes back in the same order.
    for (remote, from) in [("T1", 6), ("T2", 10), ("T4", 20)] {
        arrive(&mut w, remote, from, 20);
    }
    w.undo(&receipt);
    assert_eq!(moving(&w), [first, second, last]);
    w.check();
}

/// The link is part of the action, and not in Wrike yet.
#[test]
fn a_new_link_counts_for_the_order_of_moves() {
    let mut w = World::with_tasks(2);
    let (first, second) = (w.id("T1"), w.id("T2"));
    let kind = LinkKind::FinishToStart;
    let edits = vec![
        Edit::SetSchedule(second, dates(10)),
        Edit::SetSchedule(first, dates(6)),
        Edit::AddLink { predecessor: first, successor: second, kind, lag: 0 },
    ];
    submit(&mut w, edits);
    assert_eq!(moving(&w), [first, second]);
}

/// Wrike moved the task away, and the user's dates are sent again. That is no new action.
#[test]
fn a_repeated_move_is_undone_with_its_action() {
    let mut w = chain(2);
    let id = w.id("T2");
    let before = w.show("T2").schedule;
    let receipt = w.edit(Edit::SetSchedule(id, dates(10)));
    let edit = w.only().id;
    let mut told = task("T2", 20);
    told.dates = Some(planned(day(4, 10), day(4, 11)));
    w.push_task(&told);
    told.updated_date = Some(at(30));
    told.dates = Some(planned(day(4, 14), day(4, 15)));
    w.fetch(&told);
    assert_eq!(w.store.view().own_dates(id, edit).unwrap(), [(edit, dates(10))]);

    let now = w.now;
    w.store.write(|tx| tx.move_again(&[edit], now)).unwrap();
    assert_eq!(w.show("T2").schedule, dates(10));
    w.undo(&receipt);
    let shown = w.show("T2").schedule;
    assert_eq!(shown.span(), before.span(), "not where Wrike had moved it");
    w.check();
}

/// What was made earlier than the move of another task does not hold a task in its place.
#[test]
fn only_dates_from_the_same_action_or_later_ones_are_kept() {
    let mut w = chain(2);
    let (first, second) = (w.id("T1"), w.id("T2"));
    w.edit(Edit::SetSchedule(second, dates(10)));
    arrive(&mut w, "T2", 10, 20);
    let receipt = w.edit(Edit::SetSchedule(first, dates(6)));
    let mover = arrive(&mut w, "T1", 6, 30);
    assert_eq!(w.store.view().own_dates(second, mover).unwrap(), []);

    w.edit(Edit::SetSchedule(second, dates(20)));
    let later = arrive(&mut w, "T2", 20, 40);
    assert_eq!(w.store.view().own_dates(second, mover).unwrap(), [(later, dates(20))]);
    // Taking the first move back is about the time of that move.
    w.undo(&receipt);
    let back = w.only().id;
    assert_eq!(w.store.view().own_dates(second, back).unwrap(), [(later, dates(20))]);
}

/// An action takes the place of an older move, and undoing it brings that one back. So its dates are
/// as new as the undo, and what else moves in it must not push the task away from them.
#[test]
fn a_move_that_an_undo_brings_back_counts_as_part_of_it() {
    let mut w = chain(2);
    let (first, second) = (w.id("T1"), w.id("T2"));
    w.edit(Edit::SetSchedule(second, dates(10)));
    let (now, edits) =
        (w.now, vec![Edit::SetSchedule(first, dates(6)), Edit::SetSchedule(second, dates(14))]);
    let batch = EditBatch { label: "Move".into(), edits };
    let (receipt, _) = w.store.submit(&batch, now).unwrap();
    arrive(&mut w, "T1", 6, 20);
    w.undo(&receipt);
    let back = w.unsettled().iter().find(|edit| edit.edit.task() == Some(first)).unwrap().id;
    let brought = arrive(&mut w, "T2", 10, 30);
    assert_eq!(w.store.view().own_dates(second, back).unwrap(), [(brought, dates(10))]);
    assert_eq!(w.store.view().last_dates(second).unwrap(), Some(brought));
}

/// A deletion knows what the task looked like, except for what the user changes in the meantime.
#[test]
fn a_deletion_remembers_what_the_user_saw() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    w.rename("T1", "Oak");
    let rename = w.only().id;
    w.edit(Edit::DeleteTask(id));
    let deletion = w.unsettled().last().unwrap().id;
    let changes = |w: &World| w.store.view().changes_since_seen(deletion).unwrap().unwrap();
    let mut told = task("T1", 20);
    told.title = Some("Oak".into());
    w.send(rename);
    w.confirm(rename, Confirmed::Task(&told));
    assert_eq!(changes(&w), []);

    told.title = Some("Elm".into());
    told.updated_date = Some(at(30));
    w.fetch(&told);
    assert_eq!(changes(&w), [(store::Slot::Title, text("Oak"), text("Elm"))]);
    let mut w = w.reopen();
    assert_eq!(changes(&w).len(), 1);

    // Whoever insists has seen the change.
    w.store.write(|tx| tx.set_aside(&[deletion], &Trouble::Conflict)).unwrap();
    w.store.write(|tx| tx.resolve(deletion, Resolution::UseMine)).unwrap();
    assert_eq!(changes(&w), []);
    w.check();
}

/// The user takes back an earlier edit after the deletion. Nobody else has done anything then, but
/// what a colleague does is still a change.
#[test]
fn a_deletion_forgets_what_the_user_takes_back() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let old = w.title("T1");
    let rename = w.rename("T1", "Oak");
    w.edit(Edit::DeleteTask(id));
    let deletion = w.unsettled().last().unwrap().id;
    let changes = |w: &World| w.store.view().changes_since_seen(deletion).unwrap().unwrap();
    w.undo(&rename);
    assert_eq!(changes(&w), []);
    let mut told = task("T1", 20);
    told.title = Some("Elm".into());
    w.fetch(&told);
    assert_eq!(changes(&w), [(store::Slot::Title, text(&old), text("Elm"))]);
    w.check();
}

/// The two halves of a move to another folder, both refused.
fn refused_move() -> (World, TaskId, [EditId; 2]) {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let (from, to) = (w.folder("YARD"), w.folder("AWAY"));
    submit(&mut w, vec![Edit::AddFolder(id, to), Edit::RemoveFolder(id, from)]);
    let halves: Vec<EditId> = w.unsettled().iter().map(|intent| intent.id).collect();
    let refused = Trouble::Rejected("No access".into());
    w.store.write(|tx| tx.set_aside(&halves, &refused)).unwrap();
    (w, id, halves.try_into().unwrap())
}

#[test]
fn both_halves_of_a_move_are_decided_together() {
    for half in [0, 1] {
        let (mut w, _, halves) = refused_move();
        w.store.write(|tx| tx.resolve(halves[half], Resolution::UseMine)).unwrap();
        let states: Vec<_> = w.unsettled().iter().map(|i| i.state).collect();
        assert_eq!(states, [IntentState::Queued; 2], "tried again by half {half}");
        w.check();

        let (mut w, id, halves) = refused_move();
        w.store.write(|tx| tx.resolve(halves[half], Resolution::Discard)).unwrap();
        assert!(w.unsettled().is_empty(), "given up by half {half}");
        assert_eq!(w.see(id).unwrap().folders, [w.folder("YARD")]);
        w.check();
    }
}

/// The write left first, but a list with a colleague's change from the same second was faster.
#[test]
fn an_answer_to_a_write_does_not_replace_a_newer_one_from_the_same_second() {
    let mut w = World::with_tasks(1);
    w.rename("T1", "Oak");
    let id = w.only().id;
    w.send(id);
    let write = w.store.next_request();
    let mut theirs = task("T1", 20);
    theirs.title = Some("Elm".into());
    w.fetch(&theirs);
    let mut mine = task("T1", 20);
    mine.title = Some("Oak".into());
    let confirmed = Confirmed::Task(&mine);
    w.store.write(|tx| tx.acknowledge(&[id], &confirmed, Some((write, w.now)))).unwrap();
    assert_eq!(w.title("T1"), "Elm");
    assert_eq!(w.store.view().to_refetch().unwrap().len(), 1, "one more look tells for certain");
}

/// An older edit waits and a newer one hides it. What a colleague changes meanwhile is hidden as well,
/// also from the user, who then takes the newer edit back.
#[test]
fn an_edit_that_an_undo_uncovers_does_not_count_as_made_on_what_nobody_saw() {
    let mut w = World::with_tasks(1);
    let id = w.id("T1");
    let told = |text: &str, at: i64| {
        let mut told = task("T1", at);
        told.description = Some(text.into());
        told
    };
    w.fetch(&told("Pine", 10));
    w.edit(Edit::SetDescription(id, "Oak".into()));
    let first = w.only().id;
    w.fetch(&told("Elm", 20));
    w.store.write(|tx| tx.set_aside(&[first], &Trouble::Conflict)).unwrap();
    // The question stays open, because the user may still need the text in it.
    let send = |w: &mut World, answer: &str, at: i64| {
        let id = w.sendable()[0].id;
        w.send(id);
        w.confirm(id, Confirmed::Task(&told(answer, at)));
    };
    let second = w.edit(Edit::SetDescription(id, "Birch".into()));
    send(&mut w, "Birch", 30);
    w.undo(&second);
    send(&mut w, "Elm", 31);
    w.store.write(|tx| tx.resolve(first, Resolution::UseMine)).unwrap();
    assert_eq!(w.only().expected, text("Elm"), "what the question has shown");

    let third = w.edit(Edit::SetDescription(id, "Ash".into()));
    w.fetch(&told("Yew", 40));
    w.undo(&third);
    let left = w.only();
    assert_eq!(left.wanted, text("Oak"));
    assert_eq!(left.expected, text("Elm"), "the user has never seen the other text");
    w.check();
}

/// Two questions about the dates of a task are answered without any new action in between.
#[test]
fn the_last_of_two_answers_counts() {
    let mut world = World::with_tasks(2);
    let id = world.id("T1");
    let mut asked = Vec::new();
    for first in [9, 16] {
        let dates = planned(day(3, first), day(3, first + 1));
        let schedule = Schedule::Planned {
            start: dates.start.unwrap(),
            due: dates.due.unwrap(),
            duration: 960,
            work_on_weekends: false,
        };
        // Whoever moves several tasks at once has not answered an older question about one of them.
        let edits = [id, world.id("T2")].map(|task| Edit::SetSchedule(task, schedule)).to_vec();
        let batch = EditBatch { label: "Move".into(), edits };
        world.store.submit(&batch, world.now).unwrap();
        let is_first = |edit: &Intent| edit.entity == Entity::Task(id);
        let edit = world.sendable().into_iter().find(is_first).unwrap().id;
        world.send(edit);
        let trouble = Trouble::Rejected("no".into());
        world.store.write(|tx| tx.set_aside(&[edit], &trouble)).unwrap();
        asked.push((edit, dates));
    }
    asked.reverse();
    for (edit, dates) in &asked {
        world.store.write(|tx| tx.resolve(*edit, Resolution::UseMine)).unwrap();
        world.send(*edit);
        world.now += jiff::SignedDuration::from_secs(1);
        let mut told = task("T1", world.now.as_second() - at(0).as_second());
        told.dates = Some(dates.clone());
        world.store.next_request();
        world.confirm(*edit, Confirmed::Task(&told));
    }
    let own = world.store.view().own_dates(id, asked[1].0).unwrap();
    assert_eq!(own.last().unwrap().0, asked[1].0, "the user wanted the older ones in the end");
    assert_eq!(world.store.view().last_dates(id).unwrap(), Some(asked[1].0));
}
