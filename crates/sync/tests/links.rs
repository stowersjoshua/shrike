//! Deleting tasks that are linked, and undoing that.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use api::request::Dates;
use api::wire::{self, RelationType};
use api::{Id, Request};
use common::{Run, count};
use jiff::civil::{Date, date};
use model::{Edit, EditBatch, LinkKind, Problem, Receipt, Resolution};
use sim::{Fault, SmallWorld};
use sync::Input;

/// The small world after a while. The boat is sanded on March 2 and 3, painted on 4 and 5 and
/// launched on the 6th. The first link has a kind and a lag of its own.
fn at_rest() -> (Run, SmallWorld) {
    let (mut run, ids) = Run::small();
    let day = date(2026, 3, 6);
    run.sim.outside().set_dates(&ids.launch, Dates::span(day, day)).unwrap();
    let links = links_of(&run, &ids.paint);
    let id = |kind| links.iter().find(|link| link.1 == kind).unwrap().0;
    let (first_id, second_id) = (id(LinkKind::FinishToStart), id(LinkKind::FinishToFinish));
    let kind = LinkKind::StartToStart;
    run.submit(Edit::ChangeLink { link: first_id, kind, lag: 480 });
    run.submit(Edit::ChangeLink { link: second_id, kind: LinkKind::FinishToStart, lag: 0 });
    run.pass(120);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    run.sent.clear();
    // The worst that Wrike may do.
    run.sim.quirks().link_moves_successor = true;
    (run, ids)
}

type Link = (Id, Id, RelationType, i64);

fn first(ids: &SmallWorld) -> Link {
    (ids.sand.clone(), ids.paint.clone(), RelationType::StartToStart, 480)
}

fn second(ids: &SmallWorld) -> Link {
    (ids.paint.clone(), ids.launch.clone(), RelationType::FinishToStart, 0)
}

/// All links between tasks in Wrike.
fn in_wrike(run: &Run) -> Vec<Link> {
    let show = |link: &wire::Dependency| {
        Some((
            link.predecessor_id.clone()?,
            link.successor_id.clone()?,
            link.relation_type.clone()?,
            link.lag_time.unwrap_or(0),
        ))
    };
    let mut links: Vec<Link> = run.sim.world().dependencies().iter().filter_map(show).collect();
    links.sort_by_key(|link| link.2 != RelationType::StartToStart);
    links
}

fn links_of(run: &Run, task: &Id) -> Vec<(model::LinkId, LinkKind, i64)> {
    let detail = run.view().detail(run.id(task)).unwrap();
    let links = detail.into_iter().flat_map(|detail| detail.links);
    links.map(|(link, _)| (link.id, link.kind, link.lag)).collect()
}

fn delete(run: &mut Run, tasks: &[&Id]) -> Receipt {
    let edits = tasks.iter().map(|task| Edit::DeleteTask(run.id(task))).collect();
    let now = run.now();
    let batch = EditBatch { label: "Delete".into(), edits };
    let (receipt, _) = run.store().submit(&batch, now).unwrap();
    run.step(Input::Tick);
    receipt
}

fn start_of(run: &Run, id: &Id) -> Date {
    let dates = run.sim.world().task(id).unwrap().dates.unwrap();
    dates.start.or(dates.due).unwrap().date()
}

/// The dates of all three tasks are as they were.
fn nothing_moved(run: &Run, ids: &SmallWorld) {
    let days = [(&ids.sand, 2), (&ids.paint, 4), (&ids.launch, 6)];
    for (task, day) in days {
        assert_eq!(start_of(run, task), date(2026, 3, day));
    }
}

fn makes_link(request: &Request) -> bool {
    matches!(request, Request::CreateDependency { .. })
}

#[test]
fn cap_undo__links_are_back_in_wrike_and_never_leave_the_screen() {
    // Wrike may bring them back itself, and what it tells may be old.
    for (brings_back, delay) in [(false, 0), (true, 0), (false, 10), (true, 10)] {
        let (mut run, ids) = at_rest();
        run.sim.quirks().restore_brings_relations = brings_back;
        run.sim.quirks().read_delay = std::time::Duration::from_secs(delay);
        let before = links_of(&run, &ids.paint);
        let receipt = delete(&mut run, &[&ids.paint]);
        run.pass(60);
        assert_eq!(in_wrike(&run), []);
        assert!(run.undo(receipt.undo));
        for _ in 0..240 {
            let shown = links_of(&run, &ids.paint);
            let what = |links: &[(_, LinkKind, i64)]| -> Vec<_> {
                let mut all: Vec<_> = links.iter().map(|(_, kind, lag)| (*kind, *lag)).collect();
                all.sort_by_key(|link| link.1);
                all
            };
            // Old answers make every new link disappear for a moment, whoever made it.
            assert!(delay > 0 || what(&shown) == what(&before), "{brings_back} {shown:?}");
            run.pass(1);
        }
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)], "{brings_back} {delay}");
        if delay > 0 {
            run.pass(1200);
        }
        assert_eq!(links_of(&run, &ids.paint), before, "the same ones as before");
        assert!(run.attention().is_empty() && run.pending() == 0);
        nothing_moved(&run, &ids);
        run.check();
    }
}

#[test]
fn cap_undo__links_need_no_request_if_the_deletion_was_never_sent() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    let receipt = delete(&mut run, &[&ids.paint]);
    assert!(run.undo(receipt.undo));
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(120);
    let is_link = |request: &Request| {
        makes_link(request) || matches!(request, Request::DeleteDependency { .. })
    };
    assert_eq!(count(&run, is_link), 0);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
}

/// Offline, and with a crash after every step of the way.
#[test]
fn cap_undo__links_survive_crashes_and_lost_answers() {
    for seconds in 0..12 {
        let (mut run, ids) = at_rest();
        let receipt = delete(&mut run, &[&ids.paint]);
        run.pass(if seconds == 0 { 3 * 24 * 3600 } else { 60 }); // Also after days.
        run.offline = true;
        assert!(run.undo(receipt.undo));
        run.crash();
        assert_eq!(links_of(&run, &ids.paint).len(), 2);
        run.disturb = Some(Box::new(|request| makes_link(request).then_some(Fault::AnswerLost)));
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(seconds);
        run.crash();
        run.pass(20);
        run.disturb = None;
        run.pass(300);
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)], "crash after {seconds} s");
        assert!(run.attention().is_empty() && run.pending() == 0);
        nothing_moved(&run, &ids);
    }
}

#[test]
fn cap_undo__links_between_deleted_tasks_come_back_in_any_order() {
    for order in [[0, 1], [1, 0]] {
        let (mut run, ids) = at_rest();
        let receipts = [delete(&mut run, &[&ids.sand]), delete(&mut run, &[&ids.paint])];
        run.pass(60);
        assert!(run.undo(receipts[order[0]].undo));
        run.pass(120);
        assert!(run.attention().is_empty(), "a link to a deleted task is no question");
        assert!(run.undo(receipts[order[1]].undo));
        run.pass(120);
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)], "{order:?}");
        assert!(run.attention().is_empty() && run.pending() == 0);
        nothing_moved(&run, &ids);
    }
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.launch, &ids.sand, &ids.paint]);
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
    nothing_moved(&run, &ids);
}

/// A colleague has deleted the other task, before the undo or right after it.
#[test]
fn cap_undo__links_to_a_task_that_is_gone_are_dropped_quietly() {
    for is_known in [true, false] {
        let (mut run, ids) = at_rest();
        let receipt = delete(&mut run, &[&ids.paint]);
        run.pass(60);
        run.sim.outside().delete_task(&ids.sand).unwrap();
        if is_known {
            run.pass(1200);
        }
        assert!(run.undo(receipt.undo));
        run.pass(1200);
        assert_eq!(in_wrike(&run), [second(&ids)]);
        assert!(run.attention().is_empty(), "{:?}", run.attention());
        assert_eq!(run.pending(), 0);
    }
}

#[test]
fn cap_undo__links_go_with_a_redo_at_any_time() {
    for seconds in [0, 1, 2, 3, 4, 5, 6, 120] {
        let (mut run, ids) = at_rest();
        let deletion = delete(&mut run, &[&ids.paint]);
        run.pass(60);
        let now = run.now();
        let (undo, _) = run.store().undo(deletion.undo, now).unwrap();
        run.step(Input::Tick);
        run.pass(seconds);
        let now = run.now();
        let (redo, _) = run.store().undo(undo.undo, now).unwrap();
        run.step(Input::Tick);
        run.pass(180);
        assert_eq!(in_wrike(&run), [], "after {seconds} s");
        assert!(run.attention().is_empty() && run.pending() == 0, "{:?}", run.attention());
        assert!(run.undo(redo.undo));
        run.pass(180);
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)], "after {seconds} s");
        assert!(run.attention().is_empty() && run.pending() == 0);
        nothing_moved(&run, &ids);
    }
}

/// What a colleague does to the links just before the deletion leaves counts.
#[test]
fn cap_undo__links_come_back_as_they_were_in_wrike() {
    let (mut run, ids) = at_rest();
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    run.sim.outside().link(&ids.sand, &ids.launch).unwrap();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.pass(180);
    let new = (ids.sand.clone(), ids.launch.clone(), RelationType::FinishToStart, 0);
    let there = in_wrike(&run);
    assert!(there.contains(&new) && there.contains(&second(&ids)), "{there:?}");
    assert_eq!(there.len(), 2, "the other one was gone before");
    assert!(run.attention().is_empty());
}

/// A colleague was faster, with another kind of link or one in the other direction.
#[test]
fn cap_undo__links_that_a_colleague_has_made_meanwhile_stay_the_only_ones() {
    for is_reverse in [false, true] {
        let (mut run, ids) = at_rest();
        let receipt = delete(&mut run, &[&ids.sand]);
        run.pass(60);
        run.offline = true;
        assert!(run.undo(receipt.undo));
        run.sim.outside().restore_task(&ids.sand).unwrap();
        let mut ends = [&ids.sand, &ids.paint];
        if is_reverse {
            ends.reverse();
            // Otherwise the link would move the first task away.
            run.sim.quirks().link_moves_successor = false;
        }
        run.sim.outside().link(ends[0], ends[1]).unwrap();
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(180);
        assert_eq!(count(&run, makes_link), 0);
        assert_eq!(in_wrike(&run).len(), 2);
        assert_eq!(links_of(&run, &ids.sand).len(), 1);
        assert!(run.attention().is_empty() && run.pending() == 0, "{:?}", run.attention());
        run.check();
    }
}

/// Somebody has moved the other task, so that Wrike would move one of them.
#[test]
fn cap_undo__links_that_would_move_a_task_ask_first() {
    for how in [Resolution::Discard, Resolution::UseMine] {
        let (mut run, ids) = at_rest();
        let receipt = delete(&mut run, &[&ids.sand]);
        run.pass(60);
        let day = date(2026, 3, 2);
        run.sim.outside().set_dates(&ids.paint, Dates::span(day, day)).unwrap();
        assert!(run.undo(receipt.undo));
        run.pass(180);
        assert_eq!(start_of(&run, &ids.paint), day);
        assert_eq!(in_wrike(&run), [second(&ids)]);
        let [item] = run.attention().try_into().unwrap();
        assert!(matches!(&item.edit, Edit::AddLink { lag: 480, .. }), "{item:?}");
        let Problem::Rejected { message } = &item.problem else { panic!("{item:?}") };
        assert!(message.contains("move “Paint the hull”"), "{message}");
        assert!(run.resolve(item.id, how));
        run.pass(180);
        assert!(run.attention().is_empty() && run.pending() == 0);
        if how == Resolution::Discard {
            assert_eq!(start_of(&run, &ids.paint), day);
            assert_eq!(in_wrike(&run), [second(&ids)]);
        } else {
            assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 3), "the user said so");
            assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
        }
    }
}

/// The user moves both tasks while they are linked again only here. Wrike gets the link first.
#[test]
fn cap_undo__links_come_back_before_what_the_user_does_next() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.offline = true;
    assert!(run.undo(receipt.undo));
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let schedule = run.task(&ids.sand).unwrap().schedule;
    run.submit(Edit::SetSchedule(run.id(&ids.sand), calendar.move_by(schedule, 5)));
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(300);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11), "Wrike moves it along, as always");
    assert!(run.attention().is_empty(), "{:?}", run.attention());
}

/// Refusals show up like those of a link that the user has just made.
#[test]
fn cap_undo__links_that_wrike_refuses_are_shown_to_the_user() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.disturb = Some(Box::new(|request| {
        makes_link(request).then_some(Fault::ServerError { code: 403, applied: false })
    }));
    assert!(run.undo(receipt.undo));
    run.pass(180);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(&item.problem, Problem::Rejected { message } if message.contains("refused")));
    run.disturb = None;
    assert!(run.resolve(item.id, Resolution::UseMine));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Wrike refuses to restore the task, and later it does not.
#[test]
fn cap_undo__links_come_back_when_the_task_does_at_last() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::UpdateTask { .. })
            .then(|| Fault::ServerError { code: 403, applied: false })
    }));
    assert!(run.undo(receipt.undo));
    run.pass(300);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.edit, Edit::RestoreTask(_)), "{item:?}");
    run.disturb = None;
    assert!(run.resolve(item.id, Resolution::UseMine));
    assert_eq!(links_of(&run, &ids.sand).len(), 1);
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// `buy_paint` is a subtask of `paint` and in no folder, so it goes and comes back with it.
#[test]
fn cap_undo__links_of_a_subtask_come_back_with_its_parent_task() {
    let (mut run, ids) = at_rest();
    run.sim
        .outside()
        .set_dates(&ids.buy_paint, Dates::span(date(2026, 3, 2), date(2026, 3, 3)))
        .unwrap();
    run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let new = (ids.buy_paint.clone(), ids.launch.clone(), RelationType::FinishToStart, 0);
    assert_eq!(links_of(&run, &ids.buy_paint).len(), 1);
    let receipt = delete(&mut run, &[&ids.paint]);
    run.pass(60);
    assert_eq!(in_wrike(&run), []);
    assert!(run.undo(receipt.undo));
    run.pass(180);
    let there = in_wrike(&run);
    assert!(there.contains(&new), "{there:?}");
    assert_eq!(there.len(), 3);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// The link is so new that reads do not show it yet, or not for long. Then the same happens to the
/// link that came back.
#[test]
fn cap_undo__links_that_were_just_made_come_back() {
    for seconds in 0..14 {
        let (mut run, ids) = at_rest();
        run.sim.quirks().read_delay = std::time::Duration::from_secs(10);
        let (predecessor, successor) = (run.id(&ids.sand), run.id(&ids.launch));
        let kind = LinkKind::FinishToStart;
        run.submit(Edit::AddLink { predecessor, successor, kind, lag: 0 });
        for round in 0..2 {
            run.pass(seconds);
            let receipt = delete(&mut run, &[&ids.launch]);
            run.pass(120);
            assert_eq!(in_wrike(&run), [first(&ids)]);
            assert!(run.undo(receipt.undo));
            run.pass(if round == 0 { 12 } else { 300 });
        }
        assert_eq!(in_wrike(&run).len(), 3, "deleted {seconds} s after it was made");
        assert!(run.attention().is_empty() && run.pending() == 0);
    }
}

/// Wrike tells that the task has links, but cannot show them.
#[test]
fn cap_undo__links_that_wrike_cannot_show_come_back() {
    let (mut run, ids) = at_rest();
    run.sim.quirks().restore_brings_relations = true;
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().restore_task(&ids.sand).unwrap();
    run.pass(2 * 3600);
    assert!(run.undo(receipt.undo));
    run.sim.quirks().restore_brings_relations = false;
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(4 * 3600);
    assert_eq!(in_wrike(&run), [second(&ids)]);
    run.disturb = None;
    assert!(run.undo(receipt.undo));
    run.pass(1200);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Right after a parent task came back, reads still show its subtask in the recycle bin.
#[test]
fn cap_undo__links_are_not_dropped_because_of_old_answers() {
    let (mut run, ids) = at_rest();
    let days = Dates::span(date(2026, 3, 2), date(2026, 3, 3));
    run.sim.outside().set_dates(&ids.buy_paint, days).unwrap();
    run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.paint]);
    run.pass(60);
    run.sim.quirks().read_delay = std::time::Duration::from_secs(10);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    assert_eq!(in_wrike(&run).len(), 3);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Wrike leaves subtasks alone that have another home.
#[test]
fn cap_undo__links_of_a_subtask_that_stayed_are_left_alone() {
    let (mut run, ids) = at_rest();
    run.sim.quirks().delete_takes_subtasks = false;
    let days = Dates::span(date(2026, 3, 2), date(2026, 3, 3));
    run.sim.outside().set_dates(&ids.buy_paint, days).unwrap();
    let link = run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.paint]);
    run.pass(60);
    assert!(run.undo(receipt.undo));
    for _ in 0..300 {
        run.pass(1);
        assert_eq!(links_of(&run, &ids.buy_paint).len(), 1);
    }
    assert_eq!(in_wrike(&run).len(), 3);
    assert!(run.sim.world().dependencies().iter().any(|there| there.id == link));
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// The request is lost, and before the engine has another look, a colleague makes a link.
#[test]
fn cap_undo__links_of_a_colleague_count_after_a_lost_request_too() {
    let (mut run, ids) = at_rest();
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.disturb = Some(Box::new(|request| makes_link(request).then_some(Fault::RequestLost)));
    assert!(run.undo(receipt.undo));
    while !run.sent.iter().any(|sent| makes_link(&sent.request)) {
        run.pass(1);
    }
    run.disturb = None;
    run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    run.pass(1200);
    let theirs = (ids.sand.clone(), ids.paint.clone(), RelationType::FinishToStart, 0);
    let there = in_wrike(&run);
    assert_eq!(there.len(), 2);
    assert!(there.contains(&theirs) && there.contains(&second(&ids)), "{there:?}");
    assert!(run.attention().is_empty() && run.pending() == 0, "{:?}", run.attention());
}

/// For Wrike it is another link than before. The engine has to look at it after a lost answer.
#[test]
fn cap_undo__links_that_came_back_can_be_changed() {
    let (mut run, ids) = at_rest();
    let link = links_of(&run, &ids.sand)[0].0;
    let change = |run: &mut Run, lag| {
        let is_first = std::cell::Cell::new(true);
        run.disturb = Some(Box::new(move |request| {
            let is_change = matches!(request, Request::UpdateDependency { .. });
            (is_change && is_first.replace(false)).then_some(Fault::AnswerLost)
        }));
        run.submit(Edit::ChangeLink { link, kind: LinkKind::StartToStart, lag });
        run.pass(120);
        let changed = (ids.sand.clone(), ids.paint.clone(), RelationType::StartToStart, lag);
        assert_eq!(in_wrike(run), [changed, second(&ids)]);
        assert!(run.attention().is_empty() && run.pending() == 0, "{:?}", run.attention());
    };
    change(&mut run, 240);
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    assert!(run.undo(receipt.undo));
    run.pass(60);
    change(&mut run, 0);
}

/// The parent task comes back only after a long time, and its subtask with it.
#[test]
fn cap_undo__links_of_a_subtask_wait_for_its_parent_task() {
    let (mut run, ids) = at_rest();
    let days = Dates::span(date(2026, 3, 2), date(2026, 3, 3));
    run.sim.outside().set_dates(&ids.buy_paint, days).unwrap();
    run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.paint]);
    run.pass(60);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::UpdateTask { .. }).then_some(Fault::RequestLost)
    }));
    assert!(run.undo(receipt.undo));
    run.pass(300);
    run.disturb = None;
    run.pass(1200);
    assert_eq!(in_wrike(&run).len(), 3);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Wrike no longer names the link, and never says what became of it.
#[test]
fn cap_undo__links_in_doubt_do_not_stop_a_deletion_forever() {
    let (mut run, ids) = at_rest();
    let link = run.view().remote_id(store::Entity::Link(links_of(&run, &ids.sand)[0].0));
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().unlink(&link.unwrap().unwrap()).unwrap();
    run.open(&ids.sand);
    run.pass(20);
    delete(&mut run, &[&ids.sand]);
    run.pass(2 * 3600);
    assert!(run.sim.world().task(&ids.sand).unwrap().scope.unwrap().is_deleted());
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// Every request counts, and none of them would say anything new.
#[test]
fn cap_undo__links_in_doubt_do_not_make_the_engine_read_a_task_over_and_over() {
    let (mut run, ids) = at_rest();
    let link = run.view().remote_id(store::Entity::Link(links_of(&run, &ids.sand)[0].0));
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().unlink(&link.unwrap().unwrap()).unwrap();
    run.open(&ids.sand);
    run.pass(20);
    delete(&mut run, &[&ids.sand]);
    run.sent.clear();
    run.pass(300);
    assert_eq!(run.pending(), 1, "nobody knows yet whether the link is there");
    let reads = count(&run, |request| matches!(request, Request::GetTasks { .. }));
    assert!(reads < 10, "{reads} reads in five minutes");
}

/// Wrike is about to move the other task along with one that the user has just moved.
#[test]
fn cap_undo__links_wait_until_moved_tasks_are_at_rest() {
    let (mut run, ids) = at_rest();
    let day = date(2026, 3, 5);
    run.sim.outside().set_dates(&ids.buy_paint, Dates::span(day, day)).unwrap();
    run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.buy_paint]);
    run.pass(60);
    run.sim.quirks().cascade_delay = std::time::Duration::from_secs(12);
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let schedule = run.task(&ids.paint).unwrap().schedule;
    run.submit(Edit::SetSchedule(run.id(&ids.paint), calendar.move_by(schedule, -1)));
    run.pass(1);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    assert_eq!(start_of(&run, &ids.launch), day, "before the end of the task that came back");
    assert_eq!(in_wrike(&run).len(), 2, "so the user has to decide");
    assert_eq!(run.attention().len(), 1);
}

/// The engine has seen the subtask, but not yet its link.
#[test]
fn cap_undo__links_of_subtasks_are_read_before_a_deletion() {
    let (mut run, ids) = at_rest();
    let days = Dates::span(date(2026, 3, 2), date(2026, 3, 3));
    run.sim.outside().set_dates(&ids.buy_paint, days).unwrap();
    run.pass(1200);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::GetDependencies { .. })
            .then_some(Fault::ServerError { code: 500, applied: false })
    }));
    run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.sim.outside().set_title(&ids.buy_paint, "Buy more paint").unwrap();
    while run.task(&ids.buy_paint).unwrap().title == "Buy paint" {
        run.pass(1);
    }
    run.disturb = None;
    let receipt = delete(&mut run, &[&ids.paint]);
    run.pass(300);
    assert_eq!(in_wrike(&run), []);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    assert_eq!(in_wrike(&run).len(), 3);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// The request to delete the first task is lost. Before it is sent again, the user deletes the second
/// one and takes that back.
#[test]
fn cap_undo__links_come_back_although_a_deletion_was_lost_at_first() {
    for (before, between) in (0..5).flat_map(|a| [0, 1, 2, 4, 8, 15].map(|b| (a, b))) {
        let (mut run, ids) = at_rest();
        let is_first = std::cell::Cell::new(true);
        run.disturb = Some(Box::new(move |request| {
            let is_deletion = matches!(request, Request::DeleteTask { .. });
            (is_deletion && is_first.replace(false)).then_some(Fault::RequestLost)
        }));
        let lost = delete(&mut run, &[&ids.sand]);
        run.pass(before);
        let other = delete(&mut run, &[&ids.paint]);
        run.pass(between);
        assert!(run.undo(other.undo));
        run.pass(120);
        assert!(run.undo(lost.undo));
        run.pass(180);
        let when = format!("after {before} s and {between} s");
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)], "{when}");
        assert!(run.attention().is_empty() && run.pending() == 0, "{when}");
    }
}

/// Nobody has read which links the task still had when the colleague deleted it.
#[test]
fn cap_undo__links_are_a_question_if_a_colleague_deleted_the_task_first() {
    for is_known in [false, true] {
        let (mut run, ids) = at_rest();
        run.offline = true;
        run.sim.outside().delete_task(&ids.sand).unwrap();
        let receipt = delete(&mut run, &[&ids.sand]);
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(if is_known { 1200 } else { 60 });
        assert_eq!(run.pending(), 0);
        assert!(run.undo(receipt.undo));
        run.pass(180);
        assert_eq!(in_wrike(&run), [second(&ids)], "not without the user");
        let [item] = run.attention().try_into().unwrap();
        assert!(matches!(&item.edit, Edit::AddLink { lag: 480, .. }), "{item:?}");
        let Problem::Rejected { message } = &item.problem else { panic!("{item:?}") };
        assert!(message.contains("somebody else may have removed it"), "{message}");
        assert!(run.resolve(item.id, Resolution::UseMine));
        run.pass(180);
        assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
        assert!(run.attention().is_empty() && run.pending() == 0);
        nothing_moved(&run, &ids);
    }
}

/// A folder that comes back brings along what was deleted in it before, but not the links.
#[test]
fn cap_undo__links_are_a_question_if_the_task_came_back_with_its_folder() {
    let (mut run, ids) = at_rest();
    let folder = run.sim.outside().create_folder(&ids.boatyard, "Rigging").unwrap();
    run.step(Input::SyncNow);
    run.pass(1200);
    let [folder, old] =
        [&folder, &ids.boatyard].map(|id| run.view().folder_by_remote(id).unwrap().unwrap());
    let launch = run.id(&ids.launch);
    run.try_submit_all(vec![Edit::AddFolder(launch, folder), Edit::RemoveFolder(launch, old)])
        .unwrap();
    run.pass(60);
    let task = delete(&mut run, &[&ids.launch]);
    run.pass(60);
    let folder = run.submit(Edit::DeleteFolder(folder));
    run.pass(180);
    assert!(run.undo(folder.undo));
    run.pass(1200);
    assert!(run.view().task(launch).unwrap().is_some(), "it is back");
    assert!(run.undo(task.undo));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids)]);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.edit, Edit::AddLink { .. }), "{item:?}");
    assert!(run.resolve(item.id, Resolution::UseMine));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// The user has changed a link that waits for its task, but the other task is gone.
#[test]
fn cap_undo__links_that_the_user_has_changed_are_not_dropped_quietly() {
    let (mut run, ids) = at_rest();
    let link = links_of(&run, &ids.sand)[0].0;
    let receipt = delete(&mut run, &[&ids.sand]);
    run.pass(60);
    run.offline = true;
    run.sim.outside().delete_task(&ids.paint).unwrap();
    assert!(run.undo(receipt.undo));
    run.submit(Edit::ChangeLink { link, kind: LinkKind::StartToStart, lag: 960 });
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(1200);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(&item.edit, Edit::AddLink { lag: 960, .. }), "{item:?}");
    assert_eq!(item.problem, Problem::TaskGone);
    assert!(run.resolve(item.id, Resolution::Discard));
    run.pass(180);
    assert!(run.attention().is_empty() && run.pending() == 0);
}

/// A subtask with a folder of its own stays when its parent task is deleted. Afterward a colleague
/// removes a link of it.
#[test]
fn cap_undo__links_that_a_colleague_removes_from_a_subtask_that_stayed_stay_gone() {
    let (mut run, ids) = at_rest();
    let days = Dates::span(date(2026, 3, 2), date(2026, 3, 3));
    run.sim.outside().set_dates(&ids.buy_paint, days).unwrap();
    let dinghy = run.view().folder_by_remote(&ids.dinghy).unwrap().unwrap();
    run.submit(Edit::AddFolder(run.id(&ids.buy_paint), dinghy));
    let link = run.sim.outside().link(&ids.buy_paint, &ids.launch).unwrap();
    run.open(&ids.buy_paint);
    run.pass(1200);
    let receipt = delete(&mut run, &[&ids.paint]);
    run.pass(60);
    assert_eq!(in_wrike(&run).len(), 1, "that of the subtask");
    run.sim.outside().unlink(&link).unwrap();
    run.pass(1200);
    assert!(run.undo(receipt.undo));
    run.pass(180);
    assert_eq!(in_wrike(&run), [first(&ids), second(&ids)]);
    assert!(run.attention().is_empty() && run.pending() == 0);
}
