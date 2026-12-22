//! What happens to the user's edits between the keyboard and Wrike.

use crate::support::{World, at, comment, day, link, planned, task};
use model::{
    Edit, EditBatch, FieldValue, Importance, LinkKind, NewTask, Problem, Resolution, Schedule,
    Side, SyncState, TaskId,
};
use store::{Confirmed, Entity, IntentState, StoreError, Trouble, Value};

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
