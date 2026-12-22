//! What the second review of the engine found. Every test says what should be true, one for each
//! finding, the worst first.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use api::request::{Dates, TaskChange};
use api::{Id, Reply, Request};
use common::{Run, count, new_task};
use jiff::SignedDuration;
use jiff::civil::{Date, date};
use model::{Edit, EditBatch, Receipt, Resolution, Schedule};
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
