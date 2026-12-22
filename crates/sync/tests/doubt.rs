//! What happens when it is not certain what somebody else did, or whether an edit arrived. No edit
//! may be lost, sent twice, sent over what a colleague did without asking, or left waiting without
//! the user knowing. And the user is not asked when nothing is in doubt.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use api::request::{Dates, DependencyChange, TaskChange};
use api::{Id, Reply, Request};
use common::{Run, count, new_task};
use jiff::SignedDuration;
use jiff::civil::{Date, date};
use model::{Edit, EditBatch, Problem, Receipt, Resolution, Schedule};
use sim::Fault;
use sync::Input;

/// Two working days in March.
fn planned(from: i8) -> Schedule {
    Schedule::Planned {
        start: date(2026, 3, from).at(9, 0, 0, 0),
        due: date(2026, 3, from + 1).at(17, 0, 0, 0),
        duration: 960,
        work_on_weekends: false,
    }
}

fn days(from: i8) -> Dates {
    Dates::span(date(2026, 3, from), date(2026, 3, from + 1))
}

fn start_of(run: &Run, id: &Id) -> Date {
    run.sim.world().task(id).unwrap().dates.unwrap().start.unwrap().date()
}

/// The small world after a while, so that nothing was read just now.
fn at_rest() -> (Run, sim::SmallWorld) {
    let (mut run, ids) = Run::small();
    run.pass(120);
    run.sent.clear();
    (run, ids)
}

/// Several edits as one action of the user.
fn submit_all(run: &mut Run, edits: Vec<Edit>) -> Receipt {
    let now = run.now();
    let batch = EditBatch { label: "Move".into(), edits };
    let (receipt, _) = run.store().submit(&batch, now).unwrap();
    run.step(Input::Tick);
    receipt
}

fn go_online(run: &mut Run) {
    run.offline = false;
    run.step(Input::Network(true));
}

fn reads(request: &Request, id: &Id) -> bool {
    matches!(request, Request::GetTasks { ids, .. } if ids.contains(id))
}

fn changes(request: &Request, id: &Id) -> bool {
    matches!(request, Request::UpdateTask { id: changed, .. } if changed == id)
}

fn is_comment(request: &Request) -> bool {
    matches!(request, Request::CreateComment { .. })
}

fn error(code: u16) -> Fault {
    Fault::ServerError { code, applied: false }
}

/// Undo sends the last edit first. So the first task goes back at the end, and Wrike moves the
/// others once more, away from where undo has just put them.
#[test]
fn undoing_a_move_of_linked_tasks_puts_all_of_them_back() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(11)),
    ];
    let receipt = submit_all(&mut run, edits);
    run.pass(120);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11));
    assert!(run.undo(receipt.undo));
    run.pass(300);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 2));
    let is_told = !run.attention().is_empty();
    assert!(is_told || start_of(&run, &ids.paint) == date(2026, 3, 4), "it is somewhere else");
}

/// The calendar sends the task under the pointer first, which can be the later one.
#[test]
fn linked_tasks_that_move_together_arrive_in_whatever_order_they_were_moved() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.paint), planned(11)),
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
    ];
    submit_all(&mut run, edits);
    run.pass(300);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    let is_told = !run.attention().is_empty();
    assert!(is_told || start_of(&run, &ids.paint) == date(2026, 3, 11), "it is somewhere else");
}

/// The first of two linked tasks was refused, and the user tries again after the second one has
/// arrived.
#[test]
fn trying_again_does_not_push_away_a_task_that_was_moved_along() {
    let (mut run, ids) = at_rest();
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &sand).then(|| error(403))));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(11)),
    ];
    submit_all(&mut run, edits);
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11));
    run.disturb = None;
    run.resolve(item.id, Resolution::UseMine);
    run.pass(300);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    let is_told = !run.attention().is_empty();
    assert!(is_told || start_of(&run, &ids.paint) == date(2026, 3, 11), "it is somewhere else");
}

/// The dates before the user's own edit come from the store, which can be old. The colleague's
/// change then looks like something that Wrike did because of that edit.
#[test]
fn dates_of_a_colleague_are_not_mistaken_for_what_wrike_moved() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(9)));
    run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(16)));
    run.pass(5);
    run.sim.outside().set_dates(&ids.paint, days(25)).unwrap();
    go_online(&mut run);
    run.pass(300);
    assert!(!run.attention().is_empty(), "the colleague's dates were replaced without asking");
}

/// The deletion arrives, but the computer goes offline before the answer. A colleague brings the
/// task back.
#[test]
fn a_task_that_a_colleague_brought_back_is_not_deleted_again() {
    let (mut run, ids) = at_rest();
    run.sim.faults().next_write(Fault::AnswerLost);
    run.submit(Edit::DeleteTask(run.id(&ids.oar_rack)));
    run.pass_until(30, |run| count(run, |r| matches!(r, Request::DeleteTask { .. })) == 1);
    run.offline = true;
    run.pass(3600);
    run.sim.outside().restore_task(&ids.oar_rack).unwrap();
    run.pass(3600);
    go_online(&mut run);
    run.pass(600);
    let task = run.sim.world().task(&ids.oar_rack).unwrap();
    assert!(!task.scope.unwrap().is_deleted(), "it was deleted twice, the second time unasked");
}

/// The design says to ask.
#[test]
fn a_task_that_a_colleague_changed_is_not_deleted_without_asking() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.submit(Edit::DeleteTask(run.id(&ids.oar_rack)));
    run.pass(5);
    run.sim.outside().set_title(&ids.oar_rack, "Build two oar racks, urgent").unwrap();
    run.pass(3600);
    go_online(&mut run);
    run.pass(120);
    assert!(!run.attention().is_empty(), "the task was deleted without asking");
}

/// A read for an earlier edit counts for a minute, also if it is older than the new edit.
#[test]
fn a_new_description_of_a_colleague_is_not_replaced() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    run.view_folder(&ids.dinghy);
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    run.pass(2);
    let text = Some("Written by Kim for an hour".into());
    let change = TaskChange { description: text, ..Default::default() };
    let request = Request::UpdateTask { id: ids.sand.clone(), change };
    run.sim.outside().request(&request).unwrap();
    run.pass(12);
    let shown = run.view().detail(sand).unwrap().unwrap().description;
    assert!(!shown.contains("Kim"), "the user has not seen it");
    run.submit(Edit::SetDescription(sand, "My thought".into()));
    run.pass(120);
    assert!(!run.attention().is_empty(), "Kim's text was replaced without asking");
}

/// A move to another folder that was refused is two entries for the user.
#[test]
fn trying_one_half_of_a_move_again_does_not_take_the_task_out_of_its_folder() {
    let (mut run, ids) = at_rest();
    run.sim.outside().set_access(&ids.garden, Some(sim::Access::Read)).unwrap();
    let folder = |id: &Id| run.view().folder_by_remote(id).unwrap().unwrap();
    let (from, to) = (folder(&ids.dinghy), folder(&ids.garden));
    let sand = run.id(&ids.sand);
    submit_all(&mut run, vec![Edit::AddFolder(sand, to), Edit::RemoveFolder(sand, from)]);
    run.pass(60);
    let items = run.attention();
    let half = items.iter().find(|item| matches!(item.edit, Edit::RemoveFolder(..)));
    if let Some(half) = half {
        run.resolve(half.id, Resolution::UseMine);
    }
    run.pass(60);
    let task = run.sim.world().task(&ids.sand).unwrap();
    assert_eq!(task.parent_ids, Some(vec![ids.dinghy.clone()]), "it is in no folder now");
}

/// The answer to a write comes after a list that already has the colleague's change from the same
/// second. Wrike counts in whole seconds.
#[test]
fn an_older_answer_from_the_same_second_does_not_win() {
    let (mut run, ids) = at_rest();
    run.view_folder(&ids.dinghy);
    run.sim.faults().next_write(Fault::Slow(Duration::from_secs(20)));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    while count(&run, |request| changes(request, &ids.sand)) == 0 {
        let soon = run.sim.now().checked_add(SignedDuration::from_millis(50)).unwrap();
        run.sim.advance_to(soon);
        run.pass(0);
    }
    run.sim.outside().set_title(&ids.sand, "Kim's").unwrap();
    run.pass(900);
    assert_eq!(run.task(&ids.sand).unwrap().title, "Kim's");
}

/// Wrike says once that it does not know the task, and from then on it only fails.
#[test]
fn an_edit_does_not_wait_forever_for_a_task_that_was_missing_once() {
    let (mut run, ids) = at_rest();
    let was_missing = Rc::new(Cell::new(false));
    let (id, missing) = (ids.sand.clone(), was_missing.clone());
    run.rewrite = Some(Box::new(move |request, reply| match reply {
        Reply::Tasks(mut page) if reads(request, &id) => {
            page.items.retain(|task| task.id != id);
            missing.set(true);
            Reply::Tasks(page)
        }
        reply => reply,
    }));
    let id = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| {
        (was_missing.get() && reads(request, &id)).then(|| error(500))
    }));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Sand it well".into()));
    run.pass(3 * 3600);
    assert!(run.pending() == 0 || !run.attention().is_empty(), "it waits, and nobody says why");
}

/// The create is lost, and Wrike never answers the search for it.
#[test]
fn a_new_task_that_cannot_be_looked_for_is_reported() {
    let (mut run, ids) = at_rest();
    run.sim.faults().next_write(Fault::RequestLost);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::ListTasks { query, .. } if query.metadata.is_some())
            .then(|| error(500))
    }));
    let edit = new_task(&run, "Buy varnish", &ids.dinghy);
    run.submit(edit);
    run.pass(6 * 3600);
    assert!(run.pending() == 0 || !run.attention().is_empty(), "it waits, and nobody says why");
}

/// Wrike says 200 and answers with exactly the dates from before.
#[test]
fn dates_that_wrike_ignores_do_not_count_as_done() {
    let (mut run, ids) = at_rest();
    let old = run.sim.world().task(&ids.sand).unwrap();
    let id = ids.sand.clone();
    run.rewrite = Some(Box::new(move |_, reply| match reply {
        Reply::Tasks(mut page) => {
            for shown in page.items.iter_mut().filter(|shown| shown.id == id) {
                shown.dates.clone_from(&old.dates);
            }
            Reply::Tasks(page)
        }
        reply => reply,
    }));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(16)));
    run.pass(600);
    assert_ne!(run.task(&ids.sand).unwrap().schedule, planned(16));
    assert!(!run.attention().is_empty(), "the bar jumps back, and nobody says why");
}

/// A list of comments is on its way while the first comment arrives. It does not have it, and is
/// what the second one is compared with. When that gets lost, the first one is taken for it.
#[test]
fn the_second_of_two_equal_comments_is_not_lost() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    let done = || Edit::AddComment { task: sand, markup: "Done".into(), reply_to: None };
    run.open(&ids.sand);
    run.pass(1);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::ListComments { .. })
            .then_some(Fault::Slow(Duration::from_secs(3)))
    }));
    run.pass(15);
    run.submit(done());
    run.pass(8);
    assert_eq!(count(&run, is_comment), 1);
    run.submit(done());
    run.disturb = Some(Box::new(|request| is_comment(request).then_some(Fault::RequestLost)));
    run.pass(600);
    let comments = run.sim.world().comments();
    let there = comments.iter().filter(|comment| comment.text.as_deref() == Some("Done")).count();
    assert!(there == 2 || !run.attention().is_empty(), "the second one is gone without a word");
}

/// The time to take a comment back is measured with the clock of the computer.
#[test]
fn a_comment_can_be_taken_back_although_the_clock_was_set() {
    let (mut run, ids) = at_rest();
    let task = run.id(&ids.sand);
    run.submit(Edit::AddComment { task, markup: "Oops".into(), reply_to: None });
    run.pass(1);
    run.set_clock_unnoticed(SignedDuration::from_mins(-2));
    run.pass(1);
    assert_eq!(count(&run, is_comment), 0, "it left after two seconds instead of five");
}

/// Goes offline right after an edit left, and comes back after two hours. In between, a colleague
/// does something.
fn lose_the_answer(run: &mut Run, fault: Fault, edit: Edit, meanwhile: impl FnOnce(&mut Run)) {
    run.sim.faults().next_write(fault);
    run.submit(edit);
    let is_write = |request: &Request| {
        matches!(request, Request::UpdateTask { .. } | Request::UpdateDependency { .. })
    };
    run.pass_until(30, |run| count(run, is_write) > 0);
    run.offline = true;
    run.pass(3600);
    meanwhile(run);
    run.pass(3600);
    go_online(run);
    run.pass(600);
}

/// The title arrived, and a colleague did not like it.
#[test]
fn a_title_that_a_colleague_set_back_is_not_sent_again() {
    let (mut run, ids) = at_rest();
    let edit = Edit::SetTitle(run.id(&ids.sand), "Sand it well".into());
    lose_the_answer(&mut run, Fault::AnswerLost, edit, |run| {
        run.sim.outside().set_title(&ids.sand, "Sand the hull").unwrap();
    });
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand the hull");
    assert_eq!(run.attention().len(), 1);
}

/// Nobody touched the task, so there is nothing to ask.
#[test]
fn an_edit_that_did_not_arrive_is_sent_again_however_long_it_took() {
    let (mut run, ids) = at_rest();
    let edit = Edit::SetTitle(run.id(&ids.sand), "Sand it well".into());
    lose_the_answer(&mut run, Fault::RequestLost, edit, |_| {});
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand it well");
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
}

/// A link does not tell when it was changed. So after a long time the user has to decide.
#[test]
fn a_link_that_a_colleague_set_back_is_not_changed_again() {
    let (mut run, ids) = at_rest();
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0;
    let edit = Edit::ChangeLink { link: link.id, kind: link.kind, lag: 960 };
    lose_the_answer(&mut run, Fault::AnswerLost, edit, |run| {
        let relation_type = api::wire::RelationType::FinishToStart;
        let change = DependencyChange { relation_type, lag_time: Some(0) };
        let request = Request::UpdateDependency { id: ids.sand_then_paint.clone(), change };
        run.sim.outside().request(&request).unwrap();
    });
    let links = run.sim.world().dependencies();
    let link = links.iter().find(|link| link.id == ids.sand_then_paint).unwrap();
    assert_eq!(link.lag_time.unwrap_or(0), 0);
    assert_eq!(run.attention().len(), 1);
}

/// The user's own changes, and what Wrike did because of them, are no reason to ask.
#[test]
fn a_task_that_only_the_user_changed_is_deleted_without_a_question() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    let (sand, paint) = (run.id(&ids.sand), run.id(&ids.paint));
    run.submit(Edit::SetTitle(paint, "Paint it twice".into()));
    run.submit(Edit::SetSchedule(sand, planned(9)));
    run.submit(Edit::DeleteTask(paint));
    run.pass(5);
    go_online(&mut run);
    run.pass(300);
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
    assert!(run.sim.world().task(&ids.paint).unwrap().scope.unwrap().is_deleted());
}

/// The colleague's change is there when the user tries again, and then the user knows it.
#[test]
fn a_deletion_goes_ahead_when_the_user_insists() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.submit(Edit::DeleteTask(run.id(&ids.oar_rack)));
    run.pass(5);
    run.sim.outside().set_title(&ids.oar_rack, "Build two oar racks").unwrap();
    go_online(&mut run);
    run.pass(120);
    let [item] = run.attention().try_into().unwrap();
    let Problem::Conflict { theirs, .. } = &item.problem else { panic!("{item:?}") };
    assert_eq!(theirs, "Title: Build two oar racks");
    run.resolve(item.id, Resolution::UseMine);
    run.pass(120);
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
    assert!(run.sim.world().task(&ids.oar_rack).unwrap().scope.unwrap().is_deleted());
}

/// The same as for a new task: only the user can find out.
#[test]
fn a_file_that_cannot_be_looked_for_is_reported() {
    let (mut run, ids) = at_rest();
    run.submit(Edit::AddAttachment { task: run.id(&ids.sand), path: "/tmp/plan.txt".into() });
    let upload = |request: &Request| matches!(request, Request::UploadAttachment { .. });
    run.disturb = Some(Box::new(move |request| upload(request).then_some(Fault::RequestLost)));
    run.pass_until(60, |run| count(run, upload) == 1);
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::ListAttachments { .. }).then(|| error(500))
    }));
    run.pass(6 * 3600);
    assert_eq!((run.attention().len(), count(&run, upload)), (1, 1));
}

/// The task had arrived. When the user tries again, it is found instead of made twice.
#[test]
fn a_new_task_that_is_tried_again_is_looked_for_first() {
    let (mut run, ids) = at_rest();
    run.sim.faults().next_write(Fault::AnswerLost);
    let search = |request: &Request| matches!(request, Request::ListTasks { query, .. } if query.metadata.is_some());
    // The list of changes would show it as well.
    run.disturb =
        Some(Box::new(|request| matches!(request, Request::ListTasks { .. }).then(|| error(500))));
    let edit = new_task(&run, "Buy varnish", &ids.dinghy);
    run.submit(edit);
    run.pass_until(6 * 3600, |run| !run.attention().is_empty());
    let [item] = run.attention().try_into().unwrap();
    run.disturb = Some(Box::new(move |request| {
        (matches!(request, Request::ListTasks { .. }) && !search(request)).then(|| error(500))
    }));
    run.resolve(item.id, Resolution::UseMine);
    run.pass(600);
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
    let tasks = run.sim.world().tasks();
    let made = tasks.iter().filter(|task| task.title.as_deref() == Some("Buy varnish"));
    assert_eq!(made.count(), 1);
}

/// Giving up the new folder of a move means that the task stays in the old one.
#[test]
fn giving_up_one_half_of_a_move_keeps_the_task_in_its_folder() {
    let (mut run, ids) = at_rest();
    run.sim.outside().set_access(&ids.garden, Some(sim::Access::Read)).unwrap();
    let folder = |id: &Id| run.view().folder_by_remote(id).unwrap().unwrap();
    let (from, to) = (folder(&ids.dinghy), folder(&ids.garden));
    let sand = run.id(&ids.sand);
    submit_all(&mut run, vec![Edit::AddFolder(sand, to), Edit::RemoveFolder(sand, from)]);
    run.pass(60);
    for _ in 0..2 {
        if let Some(item) = run.attention().first() {
            run.resolve(item.id, Resolution::Discard);
        }
        run.pass(60);
    }
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
    let task = run.sim.world().task(&ids.sand).unwrap();
    assert_eq!(task.parent_ids, Some(vec![ids.dinghy.clone()]));
    assert_eq!(run.task(&ids.sand).unwrap().folders, vec![from]);
}

/// Undo after a task had to be moved twice, because Wrike had moved it away.
#[test]
fn undoing_a_move_that_had_to_be_repeated_goes_back_to_the_start() {
    let (mut run, ids) = at_rest();
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &sand).then(|| error(403))));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(11)),
    ];
    let receipt = submit_all(&mut run, edits);
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    run.disturb = None;
    run.resolve(item.id, Resolution::UseMine);
    run.pass(300);
    assert!(run.undo(receipt.undo));
    run.pass(300);
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 2));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4));
}

/// A task that the user moved on another day goes along with the one before it, as always in Wrike.
#[test]
fn a_task_from_an_earlier_action_follows_the_one_before_it() {
    let (mut run, ids) = at_rest();
    run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(11)));
    run.pass(300);
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(9)));
    run.pass(300);
    assert_eq!((run.attention(), run.pending()), (vec![], 0));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 18), "as far as the first one");
}
