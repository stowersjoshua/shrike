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

/// The same, but the second task has yet another edit waiting while the first one moves it away.
/// The user takes that one back, and what counts then are the dates from before it.
#[test]
fn a_task_that_was_moved_along_returns_although_a_later_edit_was_waiting() {
    // The later edit was certainly not taken, or nobody knows.
    for code in [429, 500] {
        moved_along_while_a_later_edit_waits(code);
    }
}

fn moved_along_while_a_later_edit_waits(code: u16) {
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
    // From now on, Wrike fails whenever the second task is to be changed.
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &paint).then(|| error(code))));
    run.resolve(item.id, Resolution::UseMine);
    let later = Edit::SetSchedule(run.id(&ids.paint), planned(24));
    let receipt = submit_all(&mut run, vec![later]);
    run.pass_until(300, |run| {
        run.sent.iter().any(|sent| {
            changes(&sent.request, &ids.paint)
                && format!("{:?}", sent.request).contains("2026-03-24")
        })
    });
    run.pass(5);
    assert_ne!(start_of(&run, &ids.paint), date(2026, 3, 11), "Wrike moved it along");
    run.undo(receipt.undo);
    run.disturb = None;
    run.pass(600);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11));
    assert!(run.attention().is_empty(), "nothing is in doubt");
}

/// Undoing a move while the second task waits for its dates again. Wrike has moved it back to where
/// it began already, so nothing has to be sent for it. That still is what the user wants last.
#[test]
fn a_task_stays_where_an_undo_wants_it_although_nothing_was_sent_for_it() {
    let (mut run, ids) = at_rest();
    let began = (start_of(&run, &ids.sand), start_of(&run, &ids.paint));
    // The second task goes back by as many days as the first one goes forward. It arrives first.
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &sand).then(|| error(403))));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(4)),
        Edit::SetSchedule(run.id(&ids.paint), planned(2)),
    ];
    let receipt = submit_all(&mut run, edits);
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &paint).then(|| error(429))));
    run.resolve(item.id, Resolution::UseMine);
    run.pass(5);
    assert_eq!(start_of(&run, &ids.paint), began.1, "Wrike moved it along");
    run.undo(receipt.undo);
    run.disturb = None;
    run.pass(600);
    assert_eq!((start_of(&run, &ids.sand), start_of(&run, &ids.paint)), began);
    assert!(run.attention().is_empty(), "nothing is in doubt");
}

/// The application can stop at any point between two writes to the disk.
#[test]
fn a_crash_while_linked_tasks_move_leaves_all_of_them_where_they_belong() {
    for undoes in [false, true] {
        for writes in 0.. {
            let (mut run, ids) = at_rest();
            run.is_fragile = true;
            let mut wanted = (start_of(&run, &ids.sand), start_of(&run, &ids.paint));
            let edits = vec![
                Edit::SetSchedule(run.id(&ids.sand), planned(9)),
                Edit::SetSchedule(run.id(&ids.paint), planned(11)),
            ];
            let receipt = submit_all(&mut run, edits);
            if undoes {
                run.pass(5);
                run.undo(receipt.undo);
            } else {
                wanted = (date(2026, 3, 9), date(2026, 3, 11));
            }
            run.store().fail_after(writes);
            let life = run.life;
            run.pass(60);
            let has_crashed = run.life != life;
            run.store().fail_after(u32::MAX);
            run.pass(600);
            let found = (start_of(&run, &ids.sand), start_of(&run, &ids.paint));
            assert_eq!(found, wanted, "after {writes} writes, with undo: {undoes}");
            assert!(run.attention().is_empty(), "nothing is in doubt after {writes} writes");
            if !has_crashed {
                assert!(writes > 5, "it never crashed");
                break;
            }
        }
    }
}

/// A task moves with the one before it, and a colleague moves it half a minute later. The first
/// look comes only after that, so Wrike's time of the change has to tell who it was.
#[test]
fn dates_that_a_colleague_gave_soon_after_a_move_are_not_replaced() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    // The connection breaks before the application has looked where Wrike moved the second one.
    run.pass_until(60, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| reads(request, &paint).then(|| error(503))));
    run.pass_until(5, |run| run.edits()[0].state == store::IntentState::Acknowledged);
    run.offline = true;
    run.disturb = None;
    run.pass(25);
    run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    go_online(&mut run);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 24), "nobody has decided yet");
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Conflict { .. }), "{item:?}");
    run.resolve(item.id, Resolution::UseMine);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12));
}

/// Wrike takes a few seconds to move the second task, and it cannot be read before the first one
/// leaves. It is looked after anyway, and the user is asked because Wrike moved it so late.
#[test]
fn a_task_that_could_not_be_read_before_a_move_is_looked_after() {
    let (mut run, ids) = at_rest();
    run.sim.quirks().cascade_delay = Duration::from_secs(5);
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| reads(request, &paint).then(|| error(500))));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    let is_sent = |run: &Run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand));
    run.pass_until(1200, is_sent);
    assert!(is_sent(&run), "one bad task holds up no others");
    run.disturb = None;
    run.pass(1200);
    for item in run.attention() {
        run.resolve(item.id, Resolution::UseMine);
    }
    run.pass(600);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12));
}

/// A colleague has given the second task other dates, and it cannot be read before the first one
/// leaves. Wrike moves it from there, so that the last change of it is Wrike's own.
#[test]
fn dates_of_a_colleague_that_could_not_be_read_before_a_move_are_not_replaced() {
    let (mut run, ids) = at_rest();
    run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| {
        let is_read = matches!(request, Request::ListTasks { .. }) || reads(request, &paint);
        is_read.then(|| error(500))
    }));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    run.pass_until(1200, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    run.disturb = None;
    run.pass(1200);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Conflict { .. }), "{item:?}");
    assert_ne!(start_of(&run, &ids.paint), date(2026, 3, 12), "nobody has decided yet");
}

/// A colleague links two tasks while the application is offline, and the user moves both. The move of
/// the first one must not leave before the application knows that Wrike moves the second one with it.
#[test]
fn a_link_that_a_colleague_made_meanwhile_is_known_before_a_move() {
    let (mut run, ids) = at_rest();
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    run.pass(1200);
    run.offline = true;
    run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    run.sim.quirks().cascade_delay = Duration::from_secs(15);
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    go_online(&mut run);
    run.pass(1200);
    for item in run.attention() {
        run.resolve(item.id, Resolution::UseMine);
    }
    run.pass(600);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12), "where the user wants it");
}

/// Lists of tasks can lag behind, for example after tasks came back from the recycle bin. While the
/// application looks at the tasks before it moves them, such a list does not name their link. Wrike
/// moves the second task all the same, four seconds after the first one.
#[test]
fn a_link_that_a_late_list_does_not_name_still_counts_for_a_move() {
    for after in 0..12 {
        let (mut run, ids) = at_rest();
        let (sand, paint) = (run.id(&ids.sand), run.id(&ids.paint));
        run.sim.quirks().cascade_delay = Duration::from_secs(4);
        run.rewrite = Some(Box::new(|request, reply| match reply {
            Reply::Tasks(mut page) if matches!(request, Request::ListTasks { .. }) => {
                for task in &mut page.items {
                    task.dependency_ids = task.dependency_ids.take().map(|_| Vec::new());
                }
                Reply::Tasks(page)
            }
            reply => reply,
        }));
        submit_all(
            &mut run,
            vec![Edit::SetSchedule(sand, planned(9)), Edit::SetSchedule(paint, planned(12))],
        );
        run.pass_for(SignedDuration::from_millis(after * 100));
        run.view_folder(&ids.dinghy);
        run.pass(300);
        assert_eq!(run.attention(), [], "nobody else did anything");
        let (first, second) = (start_of(&run, &ids.sand), start_of(&run, &ids.paint));
        let wanted = (date(2026, 3, 9), date(2026, 3, 12));
        assert_eq!((first, second), wanted, "with a list {after} tenths of a second later");
    }
}

/// A colleague gives the second task other dates in the very second in which the first one moves.
/// Wrike's times do not tell the two apart, but Wrike never makes a task longer.
#[test]
fn longer_dates_of_a_colleague_are_not_taken_for_a_move_by_wrike() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    run.pass_until(60, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    let longer = Dates::span(date(2026, 3, 24), date(2026, 3, 27));
    run.sim.outside().set_dates(&ids.paint, longer).unwrap();
    run.pass(1200);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 24), "nobody has decided yet");
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Conflict { .. }), "{item:?}");
}

/// Right after the first task has moved, the connection breaks, and a colleague moves the same task
/// somewhere else. Wrike moves the second one along again, but this time because of the colleague.
#[test]
fn what_moves_along_with_a_move_of_a_colleague_is_theirs() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    run.pass_until(60, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| reads(request, &paint).then(|| error(503))));
    run.pass_until(5, |run| run.edits()[0].state == store::IntentState::Acknowledged);
    run.offline = true;
    run.pass(90);
    run.sim.outside().set_dates(&ids.sand, days(18)).unwrap();
    let theirs = start_of(&run, &ids.paint);
    assert!(theirs > date(2026, 3, 18), "Wrike moves it along: {theirs}");
    go_online(&mut run);
    // Until then, the application has only heard from the first one.
    run.pass(30);
    run.disturb = None;
    run.pass(1200);
    assert_eq!(start_of(&run, &ids.paint), theirs, "nobody has decided yet");
    let items = run.attention();
    let is_asked = |item: &&model::AttentionItem| item.task == Some(run.id(&ids.paint));
    assert!(items.iter().any(|item| is_asked(&item)), "{items:?}");
}

/// A third task after the two linked ones, planned for March 9 and 10.
fn with_a_third_task() -> (Run, sim::SmallWorld, Id) {
    let (mut run, ids) = at_rest();
    let third = run.sim.outside().create_task(&ids.dinghy, "Sew the sail").unwrap();
    run.sim.outside().set_dates(&third, days(9)).unwrap();
    run.sim.outside().link(&ids.paint, &third).unwrap();
    run.pass(300);
    run.sent.clear();
    (run, ids, third)
}

/// The user moves three linked tasks, and the answer to the first move is lost. In the second in
/// which that move takes effect, a colleague gives the second task longer dates, and Wrike takes the
/// third one along with it. By its time and its length that could come from the user's move, but
/// somebody else has certainly changed the task before it.
#[test]
fn what_moves_along_with_a_later_task_of_a_colleague_is_theirs() {
    let (mut run, ids, third) = with_a_third_task();
    let (is_first, sand) = (Cell::new(true), ids.sand.clone());
    run.disturb = Some(Box::new(move |request| {
        let is_it = changes(request, &sand) && is_first.replace(false);
        is_it.then_some(Fault::AppliedLate(Duration::from_secs(4)))
    }));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(3)),
        Edit::SetSchedule(run.id(&ids.paint), planned(5)),
        Edit::SetSchedule(run.id(&third), planned(10)),
    ];
    submit_all(&mut run, edits);
    run.pass_until(60, |run| start_of(run, &ids.sand) == date(2026, 3, 3));
    let longer = Dates::span(date(2026, 3, 16), date(2026, 3, 20));
    run.sim.outside().set_dates(&ids.paint, longer).unwrap();
    let theirs = start_of(&run, &third);
    assert!(theirs > date(2026, 3, 20), "Wrike moves it along: {theirs}");
    run.pass(1200);
    assert_eq!(start_of(&run, &third), theirs, "nobody has decided yet");
    let asked: Vec<_> = run.attention().iter().filter_map(|item| item.task).collect();
    assert!(asked.contains(&run.id(&third)), "the user is asked");
}

/// The same on a normal connection, at any time around the move, also after the look that follows
/// it, and also if the user gave the second task no dates.
#[test]
fn a_change_in_the_middle_of_a_chain_is_noticed_whenever_it_comes() {
    let mut lost = Vec::new();
    for has_second in [true, false] {
        for tenths in (0..60).step_by(3) {
            let (mut run, ids, third) = with_a_third_task();
            let mut edits = vec![
                Edit::SetSchedule(run.id(&ids.sand), planned(3)),
                Edit::SetSchedule(run.id(&third), planned(10)),
            ];
            if has_second {
                edits.push(Edit::SetSchedule(run.id(&ids.paint), planned(5)));
            }
            submit_all(&mut run, edits);
            run.pass_for(SignedDuration::from_millis(tenths * 100));
            let longer = Dates::span(date(2026, 3, 16), date(2026, 3, 20));
            run.sim.outside().set_dates(&ids.paint, longer).unwrap();
            let theirs = run.sim.now();
            run.pass(900);
            let is_replaced =
                run.sent.iter().any(|sent| sent.at > theirs && changes(&sent.request, &third));
            let is_asked = run.attention().iter().any(|item| item.task == Some(run.id(&third)));
            if is_replaced && !is_asked {
                lost.push((has_second, tenths));
            }
        }
    }
    assert_eq!(lost, [], "(second task moved, tenths of a second) replaced without a question");
}

/// Two seconds after the first move, a colleague moves the same task, and Wrike takes the others
/// along. The user gave dates to the last one only, and nothing else tells who has moved that.
#[test]
fn what_moves_along_when_a_colleague_moves_the_first_task_again_is_theirs() {
    let (mut run, ids, third) = with_a_third_task();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(3)),
        Edit::SetSchedule(run.id(&third), planned(10)),
    ];
    submit_all(&mut run, edits);
    run.pass(2);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 3));
    run.sim.outside().set_dates(&ids.sand, days(16)).unwrap();
    let theirs = start_of(&run, &third);
    assert!(theirs > date(2026, 3, 16), "Wrike moves it along: {theirs}");
    run.pass(900);
    assert_eq!(start_of(&run, &third), theirs, "nobody has decided yet");
    let asked: Vec<_> = run.attention().iter().filter_map(|item| item.task).collect();
    assert!(asked.contains(&run.id(&third)), "the user is asked");
}

/// The user moves a task twice, and a colleague moves it as well. The user is asked, insists, and
/// takes the second move back before it has left, so the first one counts again. They have seen the
/// dates of the colleague by then and need no other question, unless the colleague has changed them
/// again since.
#[test]
fn dates_that_an_undo_brings_back_replace_only_what_the_user_has_seen() {
    for changes_again in [false, true] {
        let (mut run, ids) = at_rest();
        let sand = run.id(&ids.sand);
        run.offline = true;
        run.submit(Edit::SetSchedule(sand, planned(9)));
        let second = run.submit(Edit::SetSchedule(sand, planned(11)));
        run.sim.outside().set_dates(&ids.sand, days(24)).unwrap();
        go_online(&mut run);
        run.pass(60);
        let [item] = run.attention().try_into().unwrap();
        assert!(matches!(&item.problem, Problem::Conflict { theirs, .. } if theirs.contains("24")));
        run.offline = true;
        run.resolve(item.id, Resolution::UseMine);
        assert!(run.undo(second.undo));
        if changes_again {
            run.sim.outside().set_dates(&ids.sand, days(26)).unwrap();
        }
        go_online(&mut run);
        run.pass(600);
        let there = if changes_again { 26 } else { 9 };
        assert_eq!(start_of(&run, &ids.sand), date(2026, 3, there));
        assert_eq!(run.attention().len(), usize::from(changes_again));
    }
}

/// A link that Wrike does not tell anything about must not hold up a move forever.
#[test]
fn a_link_that_cannot_be_read_holds_up_no_move_forever() {
    let (mut run, ids) = at_rest();
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    let link = run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    run.disturb = Some(Box::new(move |request| {
        matches!(request, Request::GetDependencies { ids } if ids.contains(&link))
            .then(|| error(500))
    }));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(9)));
    run.pass(1200);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
}

/// Wrike moves the second task late, and meanwhile the user has linked it with yet another one. Wrike
/// does not say which of the two moved it, so the user does.
#[test]
fn a_late_move_is_not_taken_for_the_effect_of_a_new_link() {
    let (mut run, ids) = at_rest();
    run.sim.quirks().cascade_delay = Duration::from_secs(6);
    run.sim.outside().set_dates(&ids.beans, days(2)).unwrap();
    run.pass(120);
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    let is_done = |edit: &store::Intent| edit.state == store::IntentState::Acknowledged;
    run.pass_until(60, |run| run.edits().iter().all(is_done));
    let (predecessor, successor) = (run.id(&ids.beans), run.id(&ids.paint));
    let kind = model::LinkKind::FinishToStart;
    run.submit(Edit::AddLink { predecessor, successor, kind, lag: 0 });
    run.pass(600);
    assert_ne!(start_of(&run, &ids.paint), date(2026, 3, 12), "Wrike moved it along");
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Conflict { .. }), "{item:?}");
    run.resolve(item.id, Resolution::UseMine);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12));
}

/// A colleague moves a task and deletes it. The question about the deletion does not show the new
/// dates, so its answer says nothing about them.
#[test]
fn bringing_a_task_back_does_not_replace_what_changed_before_it_was_deleted() {
    let (mut run, ids) = at_rest();
    run.offline = true;
    run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(12)));
    run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    run.sim.outside().delete_task(&ids.paint).unwrap();
    go_online(&mut run);
    run.pass(1200);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::TaskGone), "{item:?}");
    run.resolve(item.id, Resolution::UseMine);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 24), "nobody has decided yet");
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Conflict { .. }), "{item:?}");
    run.resolve(item.id, Resolution::UseMine);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12));
}

/// The user moves the first task while the second one is deleted, and brings that one back at once.
/// Wrike takes a few seconds until it moves what comes after the first one, and that is the second
/// one again by then.
#[test]
fn a_task_that_is_back_is_looked_after_when_wrike_moves_it_late() {
    let (mut run, ids) = at_rest();
    run.sim.quirks().restore_brings_relations = true;
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &paint).then(|| error(503))));
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    submit_all(&mut run, edits);
    run.pass(60);
    run.sim.outside().delete_task(&ids.paint).unwrap();
    run.pass(1200);
    run.disturb = None;
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::TaskGone), "{item:?}");
    run.sim.quirks().cascade_delay = Duration::from_secs(5);
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(16)));
    run.resolve(item.id, Resolution::UseMine);
    run.pass(1200);
    for item in run.attention() {
        run.resolve(item.id, Resolution::UseMine);
    }
    run.pass(600);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 16));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12), "where the user wants it");
}

/// Two linked tasks that the user has moved were deleted, and the user wants them nevertheless. Wrike
/// brings the link back together with the second one, so nothing names it while the first one is still
/// alone. Also if a colleague had made the link only just before that.
#[test]
fn linked_tasks_that_come_back_together_stay_where_the_user_put_them() {
    let mut wrong = Vec::new();
    let delays = [0, 2, 5, 15];
    for case in delays.iter().flat_map(|delay| [0, 1, 2, 3].map(|kind| (*delay, kind))) {
        let (delay, kind) = case;
        let (sand_first, is_new_link) = (kind % 2 == 0, kind >= 2);
        let (mut run, ids) = at_rest();
        run.sim.quirks().restore_brings_relations = true;
        run.offline = true;
        let edits = vec![
            Edit::SetSchedule(run.id(&ids.sand), planned(9)),
            Edit::SetSchedule(run.id(&ids.paint), planned(12)),
        ];
        submit_all(&mut run, edits);
        let mut colleague = run.sim.outside();
        if is_new_link {
            colleague.unlink(&ids.sand_then_paint).unwrap();
            colleague.link(&ids.sand, &ids.paint).unwrap();
        }
        // Wrike keeps the link with the one that was deleted first.
        colleague.delete_task(&ids.paint).unwrap();
        colleague.delete_task(&ids.sand).unwrap();
        go_online(&mut run);
        run.pass(1200);
        let mut waiting = run.attention();
        assert_eq!(waiting.len(), 2, "{waiting:?}");
        assert!(waiting.iter().all(|item| matches!(item.problem, Problem::TaskGone)));
        waiting.sort_by_key(|item| (item.task == Some(run.id(&ids.sand))) != sand_first);
        run.sim.quirks().cascade_delay = Duration::from_secs(delay);
        for item in waiting {
            run.resolve(item.id, Resolution::UseMine);
        }
        run.pass(1200);
        assert_eq!(run.pending(), 0);
        assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
        let (there, asked) = (start_of(&run, &ids.paint), run.attention().len());
        // Whether a late move was Wrike's own doing cannot be told.
        let is_quick = delay == 0;
        if there != date(2026, 3, 12) && asked == 0 || is_quick && asked > 0 {
            wrong.push((delay, sand_first, is_new_link, there, asked));
        }
    }
    assert_eq!(
        wrong,
        [],
        "(delay, first task first, new link, where the second one is, questions)"
    );
}

/// The user moves two linked tasks and takes that back, but the first one only goes back later. By
/// then a colleague has given the second one the very dates that the user no longer wanted. They are
/// not the user's, so they are not sent again when Wrike moves the task along.
#[test]
fn dates_that_the_user_took_back_do_not_return() {
    let (mut run, ids) = at_rest();
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    let receipt = submit_all(&mut run, edits);
    run.pass(120);
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &sand).then(|| error(403))));
    assert!(run.undo(receipt.undo));
    run.pass(120);
    run.disturb = None;
    let [item] = run.attention().try_into().unwrap();
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "back where it was");
    run.sim.outside().set_dates(&ids.paint, days(12)).unwrap();
    run.pass(300);
    run.sent.clear();
    run.resolve(item.id, Resolution::UseMine);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 2));
    assert_eq!(count(&run, |request| changes(request, &ids.paint)), 0, "nobody wanted that");
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 5), "Wrike moved it along");
}

/// A move of one task and then a move of two have to wait for the user, who insists on the later
/// dates of the second task and then on the earlier ones. So those count when the first one moves.
#[test]
fn the_dates_that_the_user_insists_on_last_are_the_ones_that_count() {
    let (mut run, ids) = at_rest();
    let (sand, paint) = (run.id(&ids.sand), run.id(&ids.paint));
    run.disturb =
        Some(Box::new(|request| matches!(request, Request::UpdateTask { .. }).then(|| error(403))));
    run.submit(Edit::SetSchedule(paint, planned(11)));
    run.pass(60);
    let [earlier] = run.attention().try_into().unwrap();
    let edits = vec![Edit::SetSchedule(sand, planned(9)), Edit::SetSchedule(paint, planned(16))];
    submit_all(&mut run, edits);
    run.pass(60);
    run.disturb = None;
    let waiting = run.attention();
    let new = |task| {
        waiting.iter().find(|item| item.id != earlier.id && item.task == Some(task)).unwrap().id
    };
    for (edit, day) in [(new(paint), 16), (earlier.id, 11)] {
        run.resolve(edit, Resolution::UseMine);
        run.pass(300);
        assert_eq!(start_of(&run, &ids.paint), date(2026, 3, day));
    }
    run.resolve(new(sand), Resolution::UseMine);
    run.pass(300);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11));
    assert!(run.attention().is_empty(), "nothing is in doubt");
}

/// The user moves a task and later the one before it. The first move has to wait for the user, who
/// insists on it after the second one. So that is where the task belongs.
#[test]
fn dates_that_the_user_insists_on_are_newer_than_a_move_made_before() {
    let (mut run, ids) = at_rest();
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &paint).then(|| error(403))));
    run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(11)));
    run.pass(60);
    let [item] = run.attention().try_into().unwrap();
    // Wrike takes the second move only after the answer about the first one has arrived.
    let sand = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| changes(request, &sand).then(|| error(403))));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(9)));
    run.pass(60);
    let waiting = run.attention();
    let mover = waiting.iter().find(|other| other.id != item.id).unwrap().id;
    run.resolve(item.id, Resolution::UseMine);
    run.pass(60);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11));
    run.disturb = None;
    run.resolve(mover, Resolution::UseMine);
    run.pass(300);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 9));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 11));
    assert!(run.attention().is_empty(), "nothing is in doubt");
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

/// Two changes in one second have the same time. An answer that shows only the first one comes late,
/// after the list has shown both.
#[test]
fn a_late_answer_from_the_same_second_is_put_right() {
    let (mut run, ids) = at_rest();
    run.sim.outside().set_title(&ids.sand, "Kim's").unwrap();
    run.pass(60);
    let mut late = run.sim.world().task(&ids.sand).unwrap();
    late.title = Some("Kim's first try".into());
    let was_late = Rc::new(Cell::new(false));
    let (id, sent) = (ids.sand.clone(), was_late.clone());
    run.rewrite = Some(Box::new(move |request, reply| match reply {
        Reply::Tasks(mut page) if reads(request, &id) && !sent.get() => {
            sent.set(true);
            for shown in page.items.iter_mut().filter(|shown| shown.id == id) {
                shown.title.clone_from(&late.title);
            }
            Reply::Tasks(page)
        }
        reply => reply,
    }));
    run.open(&ids.sand);
    run.step(Input::Viewing { scope: None, task: None });
    run.pass(60);
    assert!(was_late.get(), "nobody read the task by id");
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

/// The answer to an edit is lost, and the user has made another one on top of it. The question
/// about the first one says nothing about the second.
#[test]
fn a_second_edit_does_not_replace_what_a_colleague_wrote_after_the_first() {
    let (mut run, ids) = at_rest();
    let task = run.id(&ids.paint);
    run.sim.faults().next_write(Fault::AnswerLost);
    run.submit(Edit::SetTitle(task, "First".into()));
    run.pass_until(30, |run| count(run, |request| changes(request, &ids.paint)) == 1);
    run.offline = true;
    run.pass(120);
    run.submit(Edit::SetTitle(task, "Second".into()));
    run.sim.outside().set_title(&ids.paint, "Of a colleague").unwrap();
    run.pass(60);
    go_online(&mut run);
    run.pass(600);
    let title = run.sim.world().task(&ids.paint).unwrap().title.unwrap();
    assert_eq!(title, "Of a colleague", "it was replaced without asking");
    assert!(!run.attention().is_empty());
}

/// The same, but the old title is back. Either the first edit never arrived, or the colleague who
/// changed the task has put the old title back. Nobody can tell, so the second edit waits as well.
#[test]
fn a_second_edit_waits_if_the_first_one_may_have_been_reversed() {
    let (mut run, ids) = at_rest();
    let task = run.id(&ids.paint);
    run.sim.faults().next_write(error(500));
    run.submit(Edit::SetTitle(task, "First".into()));
    run.pass_until(30, |run| count(run, |request| changes(request, &ids.paint)) == 1);
    let before = run.sim.world().task(&ids.paint).unwrap().title.unwrap();
    run.offline = true;
    run.pass(120);
    run.submit(Edit::SetTitle(task, "Second".into()));
    // Wrike has only one time for all changes of a task.
    run.sim.outside().set_dates(&ids.paint, days(25)).unwrap();
    run.pass(60);
    go_online(&mut run);
    run.pass(600);
    let title = run.sim.world().task(&ids.paint).unwrap().title.unwrap();
    assert_eq!(title, before);
    let waiting = run.attention();
    let second = waiting
        .iter()
        .find(|item| matches!(&item.edit, Edit::SetTitle(_, title) if title == "Second"));
    run.resolve(second.unwrap().id, Resolution::UseMine);
    run.pass(60);
    assert_eq!(run.sim.world().task(&ids.paint).unwrap().title.unwrap(), "Second");
}
