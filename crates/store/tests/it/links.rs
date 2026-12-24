//! Links of a task that is deleted and brought back.

use api::wire::{self, RelationType};
use jiff::SignedDuration;
use model::{Edit, EditBatch, EditId, Link, LinkId, LinkKind, Receipt, TaskId};
use store::{Comeback, Confirmed, Entity, Intent, IntentState, Slot, Trouble};

use crate::support::{World, link, task};

/// T1 → T2 → T3. The first link has a kind and a lag of its own.
fn chain() -> World {
    let mut world = World::with_tasks(3);
    tell_links(&mut world, &[start_to_start(), link("L23", "T2", "T3")]);
    world
}

fn start_to_start() -> wire::Dependency {
    let kind = Some(RelationType::StartToStart);
    wire::Dependency { relation_type: kind, lag_time: Some(480), ..link("L12", "T1", "T2") }
}

fn tell_links(world: &mut World, links: &[wire::Dependency]) {
    let asked = world.store.next_request();
    world.store.write(|tx| tx.apply_links(links, asked)).unwrap();
}

/// A task as Wrike has it now, with these links. Its folders and parent tasks are as they were.
fn answer(world: &World, remote: &str, is_deleted: bool, links: &[&str]) -> wire::Task {
    let mut told = task(remote, world.now.as_second() - crate::support::at(0).as_second());
    told.dependency_ids = Some(links.iter().map(|id| (*id).into()).collect());
    (told.parent_ids, told.super_task_ids) = (None, None);
    if is_deleted {
        told.scope = serde_json::from_value("RbTask".into()).ok();
    }
    told
}

/// Every link that is shown, with the numbers of its tasks.
fn shown(world: &World) -> Vec<(i64, i64, LinkKind, i64)> {
    let mut all: Vec<Link> = Vec::new();
    for remote in ["T1", "T2", "T3"] {
        let detail = world.store.view().detail(world.id(remote)).unwrap();
        all.extend(detail.into_iter().flat_map(|detail| detail.links).map(|(link, _)| link));
    }
    all.sort_by_key(|link| (link.predecessor, link.successor, link.id));
    all.dedup();
    let number = |task: TaskId| (1..=3).find(|n| world.id(&format!("T{n}")) == task).unwrap();
    let show =
        |link: &Link| (number(link.predecessor), number(link.successor), link.kind, link.lag);
    all.iter().map(show).collect()
}

const FIRST: (i64, i64, LinkKind, i64) = (1, 2, LinkKind::StartToStart, 480);
const SECOND: (i64, i64, LinkKind, i64) = (2, 3, LinkKind::FinishToStart, 0);

fn link_id(world: &World, remote: &str) -> LinkId {
    let detail = world.store.view().detail(world.id("T2")).unwrap().unwrap();
    let kind = if remote == "L12" { FIRST.2 } else { SECOND.2 };
    detail.links.iter().find(|(link, _)| link.kind == kind).unwrap().0.id
}

/// Sends what waits, and Wrike does what it does: a deletion cuts the links, a restore does not
/// bring them back. New links are not sent.
fn sync_tasks(world: &mut World) {
    loop {
        world.now += SignedDuration::from_secs(1);
        let next = world.sendable().into_iter().find(|edit| edit.slot == Slot::Exists);
        let Some(edit) = next else { return };
        let Entity::Task(id) = edit.entity else { panic!("{edit:?}") };
        let remote = (1..=4).map(|n| format!("T{n}")).find(|n| world.id(n) == id).unwrap();
        let told = answer(world, &remote, matches!(edit.edit, Edit::DeleteTask(_)), &[]);
        world.send(edit.id);
        answered(world, edit.id, &told);
        world.check();
    }
}

/// Wrike's own answer to a deletion or a restore.
fn answered(world: &mut World, edit: EditId, told: &wire::Task) {
    let asked = world.store.next_request();
    let answer = Some((asked, world.now));
    world.store.write(|tx| tx.acknowledge(&[edit], &Confirmed::Task(told), answer)).unwrap();
}

/// What is to become of the links that wait to be made, if Wrike does not have them.
fn comebacks(world: &World) -> Vec<Comeback> {
    let view = world.store.view();
    new_links(world).iter().map(|edit| view.comeback(edit.id, world.now).unwrap()).collect()
}

fn delete(world: &mut World, tasks: &[&str]) -> Receipt {
    let edits = tasks.iter().map(|task| Edit::DeleteTask(world.id(task))).collect();
    world.now += SignedDuration::from_secs(1);
    let batch = EditBatch { label: "Delete".into(), edits };
    world.store.submit(&batch, world.now).unwrap().0
}

/// The links that wait to be made.
fn new_links(world: &World) -> Vec<Intent> {
    let mut waiting = world.unsettled();
    waiting.retain(|edit| matches!(edit.edit, Edit::AddLink { .. }));
    waiting
}

#[test]
fn cap_undo__links_come_back_as_they_were_and_wait_for_their_task() {
    let mut world = chain();
    let old = link_id(&world, "L12");
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    assert_eq!(shown(&world), []);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND], "at once");
    assert_eq!(link_id(&world, "L12"), old, "for the rest of the application it is the old one");
    let waiting = new_links(&world);
    assert_eq!(waiting.len(), 2);
    assert!(waiting.iter().all(|edit| edit.comes_back));
    let first: Vec<_> = world.sendable().into_iter().map(|edit| edit.edit).collect();
    assert_eq!(first, [Edit::RestoreTask(world.id("T2"))], "the task has to be there first");

    let mut world = world.reopen();
    assert_eq!(shown(&world), [FIRST, SECOND], "after a restart");
    sync_tasks(&mut world);
    assert_eq!(shown(&world), [FIRST, SECOND], "Wrike says that the task has no links");
    assert_eq!(world.sendable().len(), 2);
    assert_eq!(comebacks(&world), [Comeback::Make; 2]);
    for (edit, told) in new_links(&world).iter().zip([start_to_start(), link("", "T2", "T3")]) {
        world.send(edit.id);
        let told = wire::Dependency { id: format!("NEW{}", edit.id.0).into(), ..told };
        world.confirm(edit.id, Confirmed::Link(&told));
        assert_eq!(shown(&world), [FIRST, SECOND]);
    }
    assert!(world.unsettled().is_empty());
    world.check();
}

#[test]
fn cap_undo__links_need_nothing_if_the_deletion_was_never_sent() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T2", "T3"]);
    assert_eq!(shown(&world), []);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert!(world.unsettled().is_empty());
    world.check();
}

/// Also if the answer to the deletion is still missing: it may have cut the links.
#[test]
fn cap_undo__links_come_back_if_the_deletion_is_on_its_way() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T2"]);
    let deletion = world.only().id;
    world.send(deletion);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(new_links(&world).len(), 2);
    let told = answer(&world, "T2", true, &[]);
    world.confirm(deletion, Confirmed::Task(&told));
    assert_eq!(shown(&world), [FIRST, SECOND]);
    // The other way round: Wrike never got it.
    let mut world = chain();
    let receipt = delete(&mut world, &["T2"]);
    let deletion = world.only().id;
    world.send(deletion);
    world.store.write(|tx| tx.requeue(&[deletion], None, true)).unwrap();
    world.undo(&receipt);
    assert!(world.unsettled().is_empty());
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

#[test]
fn cap_undo__links_between_deleted_tasks_come_back_with_the_last_one() {
    for order in [[0, 1], [1, 0]] {
        let mut world = chain();
        let receipts = [delete(&mut world, &["T1"]), delete(&mut world, &["T2"])];
        sync_tasks(&mut world);
        world.undo(&receipts[order[0]]);
        let alone = if order[0] == 0 { vec![] } else { vec![SECOND] };
        assert_eq!(shown(&world), alone, "{order:?}");
        sync_tasks(&mut world);
        world.undo(&receipts[order[1]]);
        assert_eq!(shown(&world), [FIRST, SECOND], "{order:?}");
        assert_eq!(new_links(&world).len(), 2);
        world.check();
    }
    // In one action.
    let mut world = chain();
    let receipt = delete(&mut world, &["T1", "T2", "T3"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(new_links(&world).len(), 2);
    world.check();
}

/// Only one of two deletions has left.
#[test]
fn cap_undo__links_come_back_although_the_second_deletion_was_never_sent() {
    let mut world = chain();
    let first = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    let second = delete(&mut world, &["T2"]);
    world.undo(&first);
    assert_eq!(shown(&world), []);
    let redo = world.undo(&second);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(new_links(&world).len(), 1, "the other one is still there");
    world.undo(&redo);
    assert!(new_links(&world).is_empty(), "it waits for the second task again");
    world.check();
}

#[test]
fn cap_undo__links_go_again_with_a_redo_and_come_back_after_it() {
    for is_sent in [false, true] {
        let mut world = chain();
        let mut receipt = delete(&mut world, &["T2"]);
        sync_tasks(&mut world);
        for _ in 0..3 {
            receipt = world.undo(&receipt);
            assert_eq!(shown(&world), [FIRST, SECOND]);
            assert_eq!(new_links(&world).len(), 2, "each of them once");
            if is_sent {
                sync_tasks(&mut world);
            }
            receipt = world.undo(&receipt);
            assert_eq!(shown(&world), []);
            assert!(new_links(&world).is_empty(), "they must not be made any more");
            if is_sent {
                sync_tasks(&mut world);
            }
            world.check();
        }
    }
}

/// Links that Wrike has made again by the time of the redo are cut once more.
#[test]
fn cap_undo__links_that_came_back_can_go_and_come_back_once_more() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    let redo = world.undo(&receipt);
    sync_tasks(&mut world);
    let made = world.only().id;
    world.send(made);
    let told = wire::Dependency { id: "NEW".into(), ..start_to_start() };
    world.confirm(made, Confirmed::Link(&told));
    let again = world.undo(&redo);
    assert!(matches!(world.only().edit, Edit::DeleteTask(_)), "the link goes by itself");
    sync_tasks(&mut world);
    world.undo(&again);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(new_links(&world).len(), 1);
    world.check();
}

/// The engine reads the task, which names the second link only, and then asks for the first one.
fn a_colleague_removes_the_first(world: &mut World) {
    let told = answer(world, "T2", false, &["L23"]);
    let asked = world.store.next_request();
    world.store.write(|tx| tx.apply_link_scan(&[told], asked)).unwrap();
    let doubtful = world.store.view().doubtful_links(&[world.id("T2")]).unwrap();
    assert_eq!(doubtful.len(), 1, "a deletion has to wait for the answer");
    is_gone(world, "L12");
}

#[test]
fn cap_undo__links_that_were_removed_before_stay_gone() {
    // By a colleague. The engine reads the task before the deletion leaves.
    let mut world = chain();
    let receipt = delete(&mut world, &["T2"]);
    a_colleague_removes_the_first(&mut world);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [SECOND]);
    assert_eq!(new_links(&world).len(), 1);
    world.check();

    // By the user.
    let mut world = chain();
    let gone = link_id(&world, "L12");
    world.edit(Edit::RemoveLink(gone));
    let removal = world.only().id;
    world.send(removal);
    world.confirm(removal, Confirmed::Removed);
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [SECOND]);

    // By the user, while it was on its way back.
    let back = link_id(&world, "L23");
    world.edit(Edit::RemoveLink(back));
    assert_eq!(shown(&world), []);
    assert!(new_links(&world).is_empty());
    let receipt = delete(&mut world, &["T3"]);
    world.undo(&receipt);
    assert_eq!(shown(&world), []);
    world.check();
}

#[test]
fn cap_undo__links_come_back_as_the_user_had_changed_them() {
    let mut world = chain();
    let edited = link_id(&world, "L12");
    let change = Edit::ChangeLink { link: edited, kind: LinkKind::FinishToFinish, lag: 960 };
    let change = world.edit(change);
    let sent = world.only().id;
    world.send(sent);
    let told = wire::Dependency {
        relation_type: Some(RelationType::FinishToFinish),
        lag_time: Some(960),
        ..start_to_start()
    };
    world.confirm(sent, Confirmed::Link(&told));
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [(1, 2, LinkKind::FinishToFinish, 960), SECOND]);
    // The change can still be undone.
    world.undo(&change);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    let made = Edit::AddLink {
        predecessor: world.id("T1"),
        successor: world.id("T2"),
        kind: FIRST.2,
        lag: FIRST.3,
    };
    assert_eq!(new_links(&world).remove(0).edit, made, "in one step");
    world.check();
}

/// Two tasks with dates, and a link that the user has made between them.
fn with_a_new_link() -> (World, Receipt) {
    let mut world = World::with_tasks(3);
    for remote in ["T1", "T2"] {
        let days = (crate::support::day(3, 2), crate::support::day(3, 3));
        let dates = Some(crate::support::planned(days.0, days.1));
        let told = wire::Task { dates, ..answer(&world, remote, false, &[]) };
        world.fetch(&told);
    }
    let (predecessor, successor) = (world.id("T1"), world.id("T2"));
    let edit = Edit::AddLink { predecessor, successor, kind: LinkKind::StartToStart, lag: 480 };
    let made = world.edit(edit);
    let sent = world.only().id;
    world.send(sent);
    world.confirm(sent, Confirmed::Link(&start_to_start()));
    (world, made)
}

/// The user undoes making a link while one of its tasks is away.
#[test]
fn cap_undo__links_that_were_taken_back_meanwhile_stay_gone() {
    let (mut world, made) = with_a_new_link();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&made);
    world.undo(&receipt);
    assert_eq!(shown(&world), []);
    assert!(new_links(&world).is_empty());
    world.check();
}

/// Wrike brought the link back with its task, although the user had taken it back meanwhile. So it
/// was there when the task was deleted once more.
#[test]
fn cap_undo__links_that_were_there_in_spite_of_an_undo_come_back() {
    let (mut world, made) = with_a_new_link();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&made);
    world.undo(&receipt);
    sync_tasks(&mut world);
    tell_links(&mut world, &[start_to_start()]);
    assert_eq!(shown(&world), [FIRST]);
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST]);
    world.check();
}

/// The user undoes making a link that came back with its task.
#[test]
fn cap_undo__links_that_came_back_can_still_be_undone() {
    let (mut world, made) = with_a_new_link();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    sync_tasks(&mut world);
    let again = world.only().id;
    world.send(again);
    let told = wire::Dependency { id: "NEW".into(), ..start_to_start() };
    world.confirm(again, Confirmed::Link(&told));
    assert_eq!(shown(&world), [FIRST]);
    let undone = world.undo(&made);
    assert_eq!(shown(&world), []);
    world.undo(&undone);
    assert_eq!(shown(&world), [FIRST]);
    world.check();
}

/// Wrike, or a colleague, was faster.
#[test]
fn cap_undo__links_that_are_there_already_show_once() {
    for remote in ["L12", "OTHER"] {
        let mut world = chain();
        let receipt = delete(&mut world, &["T1"]);
        sync_tasks(&mut world);
        world.undo(&receipt);
        sync_tasks(&mut world);
        let there = wire::Dependency { id: remote.into(), ..start_to_start() };
        tell_links(&mut world, std::slice::from_ref(&there));
        assert_eq!(shown(&world), [FIRST, SECOND]);
        world.check();
        let edit = world.only().id;
        world.confirm(edit, Confirmed::Link(&there));
        assert_eq!(shown(&world), [FIRST, SECOND]);
        assert!(world.unsettled().is_empty());
        world.check();
    }
}

/// The engine drops links whose other end is gone. If that one is restored as well, they are back.
#[test]
fn cap_undo__links_that_were_given_up_come_back_with_the_other_task() {
    let mut world = chain();
    let receipts = [delete(&mut world, &["T1"]), delete(&mut world, &["T2"])];
    sync_tasks(&mut world);
    world.undo(&receipts[0]);
    let redo = world.undo(&receipts[1]);
    let first = new_links(&world).remove(0);
    world.store.write(|tx| tx.drop_links(&[first.id], false)).unwrap();
    assert_eq!(world.store.view().intent(first.id).unwrap().state, IntentState::Discarded);
    assert_eq!(world.store.view().attention_count().unwrap(), 0, "without a word");
    assert_eq!(shown(&world), [SECOND]);
    let undo = world.undo(&redo);
    world.undo(&undo);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    // But not if something else is there instead, or if the user has said no.
    let first = new_links(&world).into_iter().find(|edit| edit.entity == first.entity).unwrap();
    world.store.write(|tx| tx.drop_links(&[first.id], true)).unwrap();
    let receipt = delete(&mut world, &["T1"]);
    world.undo(&receipt);
    assert_eq!(shown(&world), [SECOND]);
    world.check();
}

/// Makes one task a subtask of another one, and takes it out of its folder.
fn put_below(world: &mut World, child: &str, parent: &str, links: &[&str]) {
    let asked = world.store.next_request();
    let mut below = answer(world, child, false, links);
    below.super_task_ids = Some(vec![parent.into()]);
    below.parent_ids = Some(Vec::new());
    world.store.write(|tx| tx.apply_task(&below, asked)).unwrap();
}

/// Tells that a task went or came back along with its parent task.
fn went_along(world: &mut World, remote: &str, is_deleted: bool) {
    world.now += SignedDuration::from_secs(1);
    let told = answer(world, remote, is_deleted, &[]);
    world.fetch(&told);
}

/// Two deletions leave at the same time. One arrives, and the other one has to be sent again.
#[test]
fn cap_undo__links_come_back_if_one_of_two_deletions_was_sent_twice() {
    for again in ["T1", "T2"] {
        let mut world = chain();
        let receipts = [delete(&mut world, &["T1"]), delete(&mut world, &["T2"])];
        let sent: Vec<Intent> = world.sendable();
        assert_eq!(sent.len(), 2);
        sent.iter().for_each(|edit| world.send(edit.id));
        let is_again = |edit: &&Intent| edit.entity == Entity::Task(world.id(again));
        let failed = sent.iter().find(is_again).unwrap().id;
        let arrived = sent.iter().find(|edit| edit.id != failed).unwrap().id;
        let told = answer(&world, if again == "T1" { "T2" } else { "T1" }, true, &[]);
        answered(&mut world, arrived, &told);
        world.store.write(|tx| tx.requeue(&[failed], None, true)).unwrap();
        sync_tasks(&mut world);
        for receipt in &receipts {
            world.undo(receipt);
        }
        assert_eq!(shown(&world), [FIRST, SECOND], "{again}");
        world.check();
    }
}

/// One deletion took the link of a subtask along. The other one, of the task at its other end, had to
/// be sent again.
#[test]
fn cap_undo__links_stay_with_the_deletion_that_took_them() {
    let orders = [["T1", "T3"], ["T3", "T1"]];
    for (order, is_known) in orders.into_iter().flat_map(|o| [(o, false), (o, true)]) {
        let mut world = chain();
        put_below(&mut world, "T2", "T1", &["L12", "L23"]);
        let receipts = order.map(|task| delete(&mut world, &[task]));
        let sent = world.unsettled();
        sent.iter().for_each(|edit| world.send(edit.id));
        let of = |task| sent.iter().find(|e| e.entity == Entity::Task(world.id(task))).unwrap().id;
        let (parent, other) = (of("T1"), of("T3"));
        let told = answer(&world, "T1", true, &[]);
        answered(&mut world, parent, &told);
        // Wrike may have told already that the link is gone, or it does so later.
        if is_known {
            is_gone(&mut world, "L23");
        }
        world.store.write(|tx| tx.requeue(&[other], None, true)).unwrap();
        if !is_known {
            is_gone(&mut world, "L23");
        }
        sync_tasks(&mut world);
        went_along(&mut world, "T2", true);
        for receipt in &receipts {
            world.undo(receipt);
        }
        sync_tasks(&mut world);
        went_along(&mut world, "T2", false);
        assert_eq!(shown(&world), [FIRST, SECOND], "{order:?} {is_known}");
        world.check();
    }
}

/// The task at the other end stays, because the user takes back its deletion in a question.
#[test]
fn cap_undo__links_come_back_if_the_other_deletion_is_given_up() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    delete(&mut world, &["T2"]);
    let other = world.only().id;
    world.undo(&receipt);
    assert_eq!(shown(&world), []);
    world.store.write(|tx| tx.set_aside(&[other], &store::Trouble::Conflict)).unwrap();
    world.store.write(|tx| tx.resolve(other, model::Resolution::Discard)).unwrap();
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// A colleague restored the task, and Wrike its links. A later deletion of another task never left.
#[test]
fn cap_undo__links_that_wrike_brought_back_are_left_alone() {
    let mut world = chain();
    delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.now += SignedDuration::from_secs(1);
    let told = answer(&world, "T2", false, &["L12", "L23"]);
    world.fetch(&told);
    tell_links(&mut world, &[start_to_start(), link("L23", "T2", "T3")]);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    let receipt = delete(&mut world, &["T3"]);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert!(new_links(&world).is_empty(), "nothing is sent");
    world.check();
}

/// The engine asks for a link that no task names any more.
fn is_gone(world: &mut World, link: &str) {
    let asked = world.store.next_request();
    world.store.write(|tx| tx.links_gone(&[link.into()], asked)).unwrap();
}

/// The same, but it is known first that the one has failed, and only then that the other arrived.
#[test]
fn cap_undo__links_come_back_if_one_of_two_deletions_failed_first() {
    for again in ["T1", "T2"] {
        let mut world = chain();
        let receipts = [delete(&mut world, &["T1"]), delete(&mut world, &["T2"])];
        let sent: Vec<Intent> = world.sendable();
        sent.iter().for_each(|edit| world.send(edit.id));
        let is_again = |edit: &&Intent| edit.entity == Entity::Task(world.id(again));
        let failed = sent.iter().find(is_again).unwrap().id;
        let arrived = sent.iter().find(|edit| edit.id != failed).unwrap().id;
        world.store.write(|tx| tx.requeue(&[failed], None, true)).unwrap();
        let told = answer(&world, if again == "T1" { "T2" } else { "T1" }, true, &[]);
        answered(&mut world, arrived, &told);
        is_gone(&mut world, "L12");
        sync_tasks(&mut world);
        for receipt in &receipts {
            world.undo(receipt);
        }
        assert_eq!(shown(&world), [FIRST, SECOND], "{again}");
        world.check();
    }
}

/// Wrike refuses one of two deletions because the task is in the recycle bin already, and later it is
/// there again. So somebody else had a hand in it, although nobody saw it deleted.
#[test]
fn cap_undo__links_are_a_question_if_the_deletion_of_the_other_task_was_refused() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T1", "T2"]);
    let sent: Vec<Intent> = world.sendable();
    sent.iter().for_each(|edit| world.send(edit.id));
    let of = |remote| sent.iter().find(|e| e.entity == Entity::Task(world.id(remote))).unwrap().id;
    let (arrived, refused) = (of("T1"), of("T2"));
    let told = answer(&world, "T1", true, &[]);
    answered(&mut world, arrived, &told);
    let trouble = Trouble::Rejected("The task is in the Recycle Bin".into());
    world.store.write(|tx| tx.set_aside(&[refused], &trouble)).unwrap();
    world.now += SignedDuration::from_secs(1);
    let told = answer(&world, "T2", false, &[]);
    world.fetch(&told);
    is_gone(&mut world, "L12");
    world.undo(&receipt);
    sync_tasks(&mut world);
    let first = new_links(&world).into_iter().find(|edit| {
        matches!(edit.edit, Edit::AddLink { predecessor, .. } if predecessor == world.id("T1"))
    });
    let comeback = world.store.view().comeback(first.unwrap().id, world.now).unwrap();
    assert_eq!(comeback, Comeback::Ask);
    world.check();
}

/// An answer no longer names the link, but nobody could look at the link itself.
#[test]
fn cap_undo__links_that_are_in_doubt_come_back() {
    let mut world = chain();
    world.now += SignedDuration::from_secs(1);
    let told = answer(&world, "T2", false, &["L23"]);
    world.fetch(&told);
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// One end is a subtask of a task that comes back only later.
#[test]
fn cap_undo__links_that_were_given_up_come_back_with_a_parent_task() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let third = delete(&mut world, &["T3"]);
    sync_tasks(&mut world);
    is_gone(&mut world, "L23");
    let first = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", true);
    world.undo(&third);
    sync_tasks(&mut world);
    assert!(new_links(&world).is_empty(), "the subtask is not there");
    world.undo(&first);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// Wrike refuses a deletion. What a colleague does afterward is not its doing.
#[test]
fn cap_undo__links_were_not_cut_by_a_deletion_that_failed() {
    let mut world = chain();
    delete(&mut world, &["T2"]);
    let refused = world.only().id;
    world.send(refused);
    let trouble = store::Trouble::Rejected("no".into());
    world.store.write(|tx| tx.set_aside(&[refused], &trouble)).unwrap();
    world.store.write(|tx| tx.resolve(refused, model::Resolution::Discard)).unwrap();
    a_colleague_removes_the_first(&mut world);
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert_eq!(shown(&world), [SECOND]);
    world.check();
}

/// The user answers a question about an edit of the deleted task, and wants it after all.
#[test]
fn cap_undo__links_come_back_if_a_question_restores_the_task() {
    let mut world = chain();
    world.rename("T2", "Another title");
    let renaming = world.only().id;
    let trouble = store::Trouble::Rejected("no".into());
    world.store.write(|tx| tx.set_aside(&[renaming], &trouble)).unwrap();
    delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.store.write(|tx| tx.resolve(renaming, model::Resolution::UseMine)).unwrap();
    assert_eq!(shown(&world), [], "it is not known yet that the task is gone");
    world.store.write(|tx| tx.set_aside(&[renaming], &store::Trouble::TaskGone)).unwrap();
    world.store.write(|tx| tx.resolve(renaming, model::Resolution::UseMine)).unwrap();
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// One task of a link is deleted by itself, the other one along with its parent task.
#[test]
fn cap_undo__links_to_a_subtask_come_back_with_its_parent_task() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let receipts = [delete(&mut world, &["T3"]), delete(&mut world, &["T1"])];
    sync_tasks(&mut world);
    went_along(&mut world, "T2", true);
    world.undo(&receipts[0]);
    // The subtask is not there, so the engine gives the link up.
    let waiting: Vec<_> = new_links(&world).iter().map(|edit| edit.id).collect();
    world.store.write(|tx| tx.drop_links(&waiting, false)).unwrap();
    world.undo(&receipts[1]);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// The user deletes a subtask and then its parent task, and the parent task goes first.
#[test]
fn cap_undo__links_of_a_subtask_that_was_deleted_itself_come_back() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let receipts = [delete(&mut world, &["T2"]), delete(&mut world, &["T1"])];
    let is_parent = |edit: &Intent| edit.entity == Entity::Task(world.id("T1"));
    let first = world.sendable().into_iter().find(is_parent).unwrap().id;
    world.send(first);
    let told = answer(&world, "T1", true, &[]);
    answered(&mut world, first, &told);
    went_along(&mut world, "T2", true);
    let second = world.only().id;
    let told = answer(&world, "T2", true, &[]);
    world.confirm(second, Confirmed::Task(&told));
    for receipt in &receipts {
        world.undo(receipt);
    }
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// The task was deleted several times, and the user goes back and forth in any order.
#[test]
fn cap_undo__links_come_back_with_the_last_undo_of_several() {
    for which in 0..2 {
        let mut world = chain();
        let mut undos = Vec::new();
        for _ in 0..2 {
            let receipt = delete(&mut world, &["T2"]);
            sync_tasks(&mut world);
            undos.push(world.undo(&receipt));
            sync_tasks(&mut world);
        }
        let last = delete(&mut world, &["T1", "T2"]);
        sync_tasks(&mut world);
        world.undo(&last);
        assert_eq!(shown(&world), [FIRST, SECOND]);
        let redo = world.undo(&undos[which]);
        assert_eq!(shown(&world), []);
        world.undo(&redo);
        assert_eq!(shown(&world), [FIRST, SECOND]);
        world.check();
    }
}

#[test]
fn cap_undo__links_of_subtasks_come_back() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", true);
    assert_eq!(shown(&world), []);
    world.undo(&receipt);
    assert_eq!(shown(&world), [], "the subtask is not there yet");
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(comebacks(&world), [Comeback::Ask; 2], "Wrike does not tell what went along");
    world.check();
}

/// Wrike has deleted the subtask along with its parent, so the user's own deletion of it was never
/// sent. It comes back with the parent as well.
#[test]
fn cap_undo__links_of_a_subtask_that_was_gone_already_come_back() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let receipt = delete(&mut world, &["T1"]);
    delete(&mut world, &["T2"]);
    let [first, second] = [0, 1].map(|at| world.unsettled()[at].id);
    let told = answer(&world, "T1", true, &[]);
    world.send(first);
    answered(&mut world, first, &told);
    went_along(&mut world, "T2", true);
    world.confirm(second, Confirmed::Seen);
    world.undo(&receipt);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    assert_eq!(new_links(&world).len(), 2);
    world.check();
}

/// An answer from right after the deletion can be older than it.
#[test]
fn cap_undo__links_of_subtasks_come_back_despite_an_old_answer() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let asked = world.store.next_request();
    let other = task("T3", 0);
    world.store.write(|tx| tx.apply_task(&other, asked)).unwrap();
    world.undo(&receipt);
    assert_eq!(new_links(&world).len(), 2);
    world.check();
}

/// A task came back and was deleted again, and of the tasks below it only the lowest was read in
/// between. That one has the link.
#[test]
fn cap_undo__links_of_a_subtask_below_one_that_was_not_read_come_back() {
    let mut world = World::with_tasks(4);
    tell_links(&mut world, &[start_to_start()]);
    put_below(&mut world, "T2", "T3", &["L12"]);
    put_below(&mut world, "T3", "T4", &[]);
    let receipt = delete(&mut world, &["T4"]);
    sync_tasks(&mut world);
    let mut gone = answer(&world, "T3", true, &[]);
    gone.super_task_ids = Some(vec!["T4".into()]);
    world.fetch(&gone);
    world.undo(&receipt);
    sync_tasks(&mut world);
    let made = world.only().id;
    world.send(made);
    let told = wire::Dependency { id: "NEW".into(), ..start_to_start() };
    world.confirm(made, Confirmed::Link(&told));
    let receipt = delete(&mut world, &["T4"]);
    sync_tasks(&mut world);
    is_gone(&mut world, "NEW");
    world.undo(&receipt);
    assert_eq!(new_links(&world).len(), 1);
    world.check();
}

/// A colleague brings a deleted task back, and Wrike does not bring back its links.
fn a_colleague_restores(world: &mut World, remote: &str) {
    went_along(world, remote, false);
    for link in ["L12", "L23"] {
        is_gone(world, link);
    }
}

/// The links of a deletion that a colleague has reversed are not the business of a later one.
#[test]
fn cap_undo__links_of_an_earlier_deletion_stay_gone() {
    for (is_linked_again, is_sent) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut world = chain();
        delete(&mut world, &["T2"]);
        sync_tasks(&mut world);
        a_colleague_restores(&mut world, "T2");
        if is_linked_again {
            tell_links(&mut world, &[link("AGAIN", "T1", "T2")]);
            assert_eq!(shown(&world).len(), 1);
            is_gone(&mut world, "AGAIN");
        }
        assert_eq!(shown(&world), []);
        let receipt = delete(&mut world, &["T2"]);
        if is_sent {
            sync_tasks(&mut world);
        }
        world.undo(&receipt);
        assert_eq!(shown(&world), [], "{is_linked_again} {is_sent}");
        assert!(new_links(&world).is_empty());
        world.check();
    }
}

/// The user undoes both deletions, but a colleague was faster with one of the tasks.
#[test]
fn cap_undo__links_are_a_question_if_a_colleague_restored_the_task_before_the_undo() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T2", "T1"]);
    sync_tasks(&mut world);
    a_colleague_restores(&mut world, "T2");
    assert_eq!(shown(&world), []);
    world.undo(&receipt);
    sync_tasks(&mut world);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(comebacks(&world), [Comeback::Ask; 2]);
    world.check();
}

/// The user deletes a task twice, because a colleague has restored it in between, and undoes both.
#[test]
fn cap_undo__links_of_the_first_of_two_deletions_come_back_with_its_own_undo() {
    let mut world = chain();
    let first = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    a_colleague_restores(&mut world, "T2");
    let second = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&second);
    sync_tasks(&mut world);
    assert_eq!(shown(&world), []);
    world.undo(&first);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    assert_eq!(comebacks(&world), [Comeback::Ask; 2]);
    world.check();
}

/// A link that waits is replaced by one in the other direction, and that one is cut as well.
#[test]
fn cap_undo__links_that_replaced_others_come_back_instead_of_them() {
    let mut world = chain();
    let first = delete(&mut world, &["T1"]);
    let second = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&first);
    sync_tasks(&mut world);
    a_colleague_restores(&mut world, "T2");
    let waiting = new_links(&world).remove(0);
    world.store.write(|tx| tx.drop_links(&[waiting.id], false)).unwrap();
    tell_links(&mut world, &[link("OTHER", "T2", "T1")]);
    let other = (2, 1, SECOND.2, SECOND.3);
    assert_eq!(shown(&world), [other]);
    let third = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&third);
    assert_eq!(shown(&world), [other]);
    world.undo(&second);
    world.check();
}

/// Before a link is made again, a colleague has made another one between the two tasks and removed it.
#[test]
fn cap_undo__links_that_were_replaced_meanwhile_are_a_question() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    is_gone(&mut world, "L12");
    world.undo(&receipt);
    sync_tasks(&mut world);
    assert_eq!(comebacks(&world), [Comeback::Make]);
    tell_links(&mut world, &[link("AGAIN", "T2", "T1")]);
    is_gone(&mut world, "AGAIN");
    assert_eq!(comebacks(&world), [Comeback::Ask]);
    world.check();
}

/// The subtask has a folder of its own, so it stays when its parent task goes. A colleague then
/// removes one of its links.
#[test]
fn cap_undo__links_of_a_subtask_that_stays_are_not_cut() {
    let mut world = chain();
    put_below(&mut world, "T2", "T1", &["L12", "L23"]);
    let asked = world.store.next_request();
    let mut told = answer(&world, "T2", false, &["L12", "L23"]);
    told.parent_ids = Some(vec!["YARD".into()]);
    world.store.write(|tx| tx.apply_task(&told, asked)).unwrap();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    is_gone(&mut world, "L12");
    assert_eq!(world.store.view().doubtful_links(&[world.id("T2")]).unwrap().len(), 1);
    is_gone(&mut world, "L23");
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST], "only the link of the deleted task itself");
    assert_eq!(new_links(&world).len(), 1);
    world.check();
}

/// Wrike should have taken the subtask along, but it was there afterward. So nobody can tell who
/// has removed its link.
#[test]
fn cap_undo__links_of_a_subtask_that_was_there_after_all_are_in_doubt() {
    for stays in [false, true] {
        let mut world = chain();
        put_below(&mut world, "T2", "T1", &["L12", "L23"]);
        let receipt = delete(&mut world, &["T1"]);
        sync_tasks(&mut world);
        went_along(&mut world, "T2", !stays);
        is_gone(&mut world, "L12");
        is_gone(&mut world, "L23");
        world.undo(&receipt);
        sync_tasks(&mut world);
        if !stays {
            went_along(&mut world, "T2", false);
        }
        // The first link is one of the deleted task itself.
        let first = if stays { Comeback::Make } else { Comeback::Ask };
        assert_eq!(comebacks(&world), [first, Comeback::Ask], "{stays}");
        world.check();
    }
}

/// A link waits because a colleague has deleted its other task. What the user does to a third task has
/// nothing to do with it.
#[test]
fn cap_undo__links_that_were_given_up_do_not_come_back_with_another_task() {
    let mut world = World::with_tasks(4);
    tell_links(&mut world, &[start_to_start()]);
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", true);
    assert!(new_links(&world).is_empty());
    let receipt = delete(&mut world, &["T4"]);
    sync_tasks(&mut world);
    world.undo(&receipt);
    assert!(new_links(&world).is_empty());
    world.check();
}

/// A colleague was faster, so the deletion never left.
#[test]
fn cap_undo__links_of_a_task_that_somebody_else_has_deleted_are_in_doubt() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T2"]);
    went_along(&mut world, "T2", true);
    is_gone(&mut world, "L12");
    is_gone(&mut world, "L23");
    let edit = world.only().id;
    world.confirm(edit, Confirmed::Seen);
    world.undo(&receipt);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    sync_tasks(&mut world);
    assert_eq!(comebacks(&world), [Comeback::Ask; 2]);
    world.check();
}

/// An answer from before the deletion comes in after it, and shows the task once more.
#[test]
fn cap_undo__links_are_in_doubt_if_the_task_seemed_to_be_back() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    went_along(&mut world, "T2", true);
    is_gone(&mut world, "L12");
    is_gone(&mut world, "L23");
    world.undo(&receipt);
    sync_tasks(&mut world);
    assert_eq!(comebacks(&world), [Comeback::Ask; 2]);
    world.check();
}

/// The user deletes the task again while it is on its way back. It is still the user's own undo that
/// brings it back.
#[test]
fn cap_undo__links_are_certain_although_the_task_is_to_go_again() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    is_gone(&mut world, "L12");
    world.undo(&receipt);
    let restore = world.unsettled().into_iter().find(|edit| edit.slot == Slot::Exists).unwrap().id;
    world.send(restore);
    let first = new_links(&world).remove(0);
    world.store.write(|tx| tx.drop_links(&[first.id], false)).unwrap();
    let receipt = delete(&mut world, &["T1"]);
    let told = answer(&world, "T1", false, &[]);
    answered(&mut world, restore, &told);
    sync_tasks(&mut world);
    world.undo(&receipt);
    sync_tasks(&mut world);
    assert_eq!(comebacks(&world), [Comeback::Make]);
    world.check();
}

/// A subtask goes with the last of its parent tasks.
#[test]
fn cap_undo__links_of_a_subtask_go_with_its_last_parent_task() {
    let mut world = World::with_tasks(4);
    tell_links(&mut world, &[start_to_start()]);
    let asked = world.store.next_request();
    let mut below = answer(&world, "T2", false, &["L12"]);
    below.super_task_ids = Some(vec!["T3".into(), "T4".into()]);
    below.parent_ids = Some(Vec::new());
    world.store.write(|tx| tx.apply_task(&below, asked)).unwrap();
    delete(&mut world, &["T3"]);
    sync_tasks(&mut world);
    let receipt = delete(&mut world, &["T4"]);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", true);
    is_gone(&mut world, "L12");
    world.undo(&receipt);
    sync_tasks(&mut world);
    went_along(&mut world, "T2", false);
    assert_eq!(new_links(&world).len(), 1);
    world.check();
}

/// Two deletions leave together, and nobody can tell which one has cut the link between the tasks. A
/// colleague restores one of them, and the user the other one.
#[test]
fn cap_undo__links_between_two_deleted_tasks_are_in_doubt_if_one_is_restored_by_somebody_else() {
    let mut world = chain();
    delete(&mut world, &["T1"]);
    let receipt = delete(&mut world, &["T2"]);
    let sent: Vec<_> = world.unsettled().iter().map(|edit| edit.id).collect();
    sent.iter().for_each(|edit| world.send(*edit));
    for (edit, remote) in sent.iter().zip(["T1", "T2"]) {
        let told = answer(&world, remote, true, &[]);
        answered(&mut world, *edit, &told);
    }
    went_along(&mut world, "T1", false);
    is_gone(&mut world, "L12");
    is_gone(&mut world, "L23");
    world.undo(&receipt);
    sync_tasks(&mut world);
    assert_eq!(comebacks(&world), [Comeback::Ask, Comeback::Make]);
    world.check();
}

/// Forgets what is older than a month, as the engine does once a day.
fn a_month_passes(world: &mut World) {
    world.now += SignedDuration::from_hours(31 * 24);
    let before = world.now - SignedDuration::from_hours(30 * 24);
    // What only stayed because of something else goes on the next day.
    for _ in 0..2 {
        world.store.write(|tx| tx.prune_history(before)).unwrap();
        world.check();
    }
}

#[test]
fn history_with_links_that_were_cut_can_be_forgotten() {
    let mut world = chain();
    let sent = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    a_month_passes(&mut world);
    assert!(world.store.undo(sent.undo, world.now).is_err(), "it is too old");

    let mut world = chain();
    let never_sent = delete(&mut world, &["T2"]);
    let undo = world.undo(&never_sent);
    a_month_passes(&mut world);
    assert!(world.store.undo(undo.undo, world.now).is_err());
    assert_eq!(shown(&world), [FIRST, SECOND]);
}

/// The other task can still come back after more than a month.
#[test]
fn cap_undo__links_that_wait_are_not_forgotten() {
    let mut world = chain();
    let first = delete(&mut world, &["T1"]);
    let second = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&first);
    sync_tasks(&mut world);
    a_month_passes(&mut world);
    assert_eq!(shown(&world), []);
    world.undo(&second);
    sync_tasks(&mut world);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// The user changes a link that waits, deletes its task once more, and undoes that.
#[test]
fn cap_undo__links_that_wait_and_were_changed_do_not_stop_the_next_undo() {
    let mut world = chain();
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    let redo = world.undo(&receipt);
    let link = link_id(&world, "L12");
    world.edit(Edit::ChangeLink { link, kind: FIRST.2, lag: 960 });
    let changed = (FIRST.0, FIRST.1, FIRST.2, 960);
    assert_eq!(shown(&world), [changed, SECOND]);
    let undo = world.undo(&redo);
    assert_eq!(shown(&world), []);
    world.undo(&undo);
    assert_eq!(shown(&world), [changed, SECOND], "as the user has changed it");
    world.check();
}

/// The user goes back and forth, and a colleague restores the task at some point. Not every step gets
/// out before the next one. In the end the deletion is undone, whichever edit has cut the links.
#[test]
fn cap_undo__links_come_back_however_often_the_user_goes_back_and_forth() {
    for (steps, colleague) in [(3, 0), (3, 1), (3, 2), (5, 0), (5, 1), (5, 2), (5, 3), (5, 4)] {
        for sent in 0..1 << (steps - 1) {
            let mut world = chain();
            let mut last = delete(&mut world, &["T2"]);
            sync_tasks(&mut world);
            for step in 0..steps {
                if step == colleague && world.see(world.id("T2")).is_none() {
                    a_colleague_restores(&mut world, "T2");
                }
                last = world.undo(&last);
                if step % 2 == 1 {
                    assert!(new_links(&world).is_empty(), "nothing is to come back after a redo");
                }
                if sent >> step & 1 == 1 {
                    sync_tasks(&mut world);
                }
                world.check();
            }
            assert_eq!(shown(&world), [FIRST, SECOND], "{steps} {colleague} {sent:b}");
        }
    }
}

/// A colleague was faster with restoring the task, so the undo has nothing to do. The user deletes the
/// task once more and then takes everything back, in a roundabout way.
#[test]
fn cap_undo__links_of_two_deletions_come_back_after_a_redo_of_the_first() {
    let mut world = chain();
    let first = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    a_colleague_restores(&mut world, "T2");
    let undone = world.undo(&first);
    // The colleague has removed the links, or Wrike never brought them back.
    for edit in new_links(&world) {
        world.store.write(|tx| tx.drop_links(&[edit.id], false)).unwrap();
    }
    let second = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    let redone = world.undo(&undone);
    world.undo(&redone);
    world.undo(&second);
    sync_tasks(&mut world);
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// The same if the task comes back because of a question, after a redo has deleted it again.
#[test]
fn cap_undo__links_come_back_if_a_question_restores_the_task_after_a_redo() {
    let mut world = chain();
    world.rename("T2", "Another title");
    let renaming = world.only().id;
    let refused = Trouble::Rejected("no".into());
    world.store.write(|tx| tx.set_aside(&[renaming], &refused)).unwrap();
    let receipt = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    a_colleague_restores(&mut world, "T2");
    let undone = world.undo(&receipt);
    world.undo(&undone);
    sync_tasks(&mut world);
    assert_eq!(shown(&world), []);
    world.store.write(|tx| tx.resolve(renaming, model::Resolution::UseMine)).unwrap();
    world.store.write(|tx| tx.set_aside(&[renaming], &Trouble::TaskGone)).unwrap();
    world.store.write(|tx| tx.resolve(renaming, model::Resolution::UseMine)).unwrap();
    assert_eq!(shown(&world), [FIRST, SECOND]);
    world.check();
}

/// There is a question about the first deletion while the user deletes the task again and undoes that.
/// Then they still want the first one, so it is the one that has cut the links.
#[test]
fn cap_undo__links_come_back_if_an_answer_deleted_the_task_later_than_a_newer_edit() {
    let mut world = chain();
    world.rename("T2", "Another title");
    let renaming = world.only().id;
    let refused = Trouble::Rejected("no".into());
    world.store.write(|tx| tx.set_aside(&[renaming], &refused)).unwrap();
    delete(&mut world, &["T2"]);
    let first = world.sendable()[0].id;
    world.store.write(|tx| tx.set_aside(&[first], &Trouble::Conflict)).unwrap();
    let second = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    world.undo(&second);
    sync_tasks(&mut world);
    for (edit, told) in new_links(&world).iter().zip([start_to_start(), link("", "T2", "T3")]) {
        world.send(edit.id);
        let told = wire::Dependency { id: format!("NEW{}", edit.id.0).into(), ..told };
        world.confirm(edit.id, Confirmed::Link(&told));
    }
    assert_eq!(shown(&world), [FIRST, SECOND]);

    world.store.write(|tx| tx.resolve(first, model::Resolution::UseMine)).unwrap();
    sync_tasks(&mut world);
    assert_eq!(shown(&world), []);
    world.store.write(|tx| tx.resolve(renaming, model::Resolution::UseMine)).unwrap();
    world.store.write(|tx| tx.set_aside(&[renaming], &Trouble::TaskGone)).unwrap();
    world.store.write(|tx| tx.resolve(renaming, model::Resolution::UseMine)).unwrap();
    assert_eq!(shown(&world), [FIRST, SECOND]);
    sync_tasks(&mut world);
    // The newer deletion looks like one that came after it, so it is not certain what has cut them.
    assert_eq!(comebacks(&world), [Comeback::Ask; 2]);
    world.check();
}

/// The user has brought back one task of a link, which waits for the other one since. Undoing the
/// deletion of that one and making it again changes nothing about it.
#[test]
fn cap_undo__links_still_wait_after_a_redo_for_the_task_that_was_brought_back_first() {
    let mut world = chain();
    let deletion = delete(&mut world, &["T2"]);
    sync_tasks(&mut world);
    is_gone(&mut world, "L12");
    let other = delete(&mut world, &["T1"]);
    sync_tasks(&mut world);
    world.undo(&other);
    sync_tasks(&mut world);
    let undone = world.undo(&deletion);
    world.undo(&undone);
    assert_eq!(shown(&world), []);
    a_colleague_restores(&mut world, "T2");
    assert_eq!(shown(&world), [FIRST], "nobody has asked for the second one");
    assert_eq!(comebacks(&world), [Comeback::Ask]);
    world.check();
}

/// The clock is set while a link waits. How long ago the task came back is what counts.
#[test]
fn cap_undo__links_are_not_made_silently_because_the_clock_was_set() {
    for hours in [-3, 3] {
        let mut world = chain();
        let receipt = delete(&mut world, &["T2"]);
        sync_tasks(&mut world);
        world.undo(&receipt);
        sync_tasks(&mut world);
        let by = SignedDuration::from_hours(hours);
        world.now += by;
        assert_eq!(comebacks(&world), [Comeback::Ask; 2], "nobody knows that it was set");
        world.store.write(|tx| tx.move_answers(by)).unwrap();
        assert_eq!(comebacks(&world), [Comeback::Make; 2]);
        world.now += SignedDuration::from_hours(1);
        assert_eq!(comebacks(&world), [Comeback::Ask; 2]);
    }
}

/// A colleague has replaced a link by one in the other direction, and nobody has looked yet what has
/// become of the old one. The deletion lists both, but only the new one was really there.
#[test]
fn cap_undo__links_that_were_there_come_back_and_not_those_in_doubt() {
    let mut world = chain();
    tell_links(&mut world, &[link("OTHER", "T2", "T1")]);
    world.now += SignedDuration::from_secs(1);
    for (remote, links) in [("T1", &["OTHER"][..]), ("T2", &["OTHER", "L23"])] {
        let told = answer(&world, remote, false, links);
        world.fetch(&told);
    }
    let there = shown(&world);
    assert_eq!(there, [(2, 1, SECOND.2, SECOND.3), SECOND]);
    for tasks in [&["T2"][..], &["T1"], &["T1", "T2"]] {
        let receipt = delete(&mut world, tasks);
        sync_tasks(&mut world);
        world.undo(&receipt);
        sync_tasks(&mut world);
        assert_eq!(shown(&world), there, "{tasks:?}");
        world.check();
    }
}
