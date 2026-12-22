//! Edits that leave late, chains that Wrike moves late, and questions that nobody needs.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::Duration;

use api::request::{CustomFieldChange, Dates, TaskChange};
use api::{Id, Request};
use common::Run;
use jiff::ToSpan;
use jiff::civil::{Date, date};
use model::{Edit, FieldValue, Importance, Resolution, Schedule, TaskId};
use sim::Fault;
use sync::{Activity, Input};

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

/// The user moves both linked tasks as one action.
fn move_both(run: &mut Run, ids: &sim::SmallWorld) {
    let edits = vec![
        Edit::SetSchedule(run.id(&ids.sand), planned(9)),
        Edit::SetSchedule(run.id(&ids.paint), planned(12)),
    ];
    run.try_submit_all(edits).unwrap();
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

/// Somebody else writes a description.
fn describe(run: &mut Run, id: &Id, text: &str) {
    let change = TaskChange { description: Some(text.into()), ..TaskChange::default() };
    run.sim.outside().request(&Request::UpdateTask { id: id.clone(), change }).unwrap();
}

/// Wrike refuses the first request of this kind, for 50 seconds.
fn hold_back(run: &mut Run, is_it: impl Fn(&Request) -> bool + 'static) {
    let is_first = Cell::new(true);
    run.disturb = Some(Box::new(move |request| {
        let is_refused = is_it(request) && is_first.replace(false);
        is_refused.then_some(Fault::TooManyRequests { retry_after: Some(Duration::from_secs(50)) })
    }));
}

/// The engine looked at the task before the first attempt. What happened until the second one,
/// 50 seconds later, it does not notice.
#[test]
fn a_title_that_was_held_back_does_not_replace_a_newer_one() {
    let (mut run, ids) = at_rest();
    let sand = ids.sand.clone();
    hold_back(&mut run, move |request| changes(request, &sand));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass(20);
    run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
    run.pass(300);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Theirs");
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// The answer to a look is on its way for 40 seconds, so it is as old as that when it comes.
#[test]
fn a_look_that_was_slow_does_not_count() {
    let (mut run, ids) = at_rest();
    let sand = ids.sand.clone();
    let is_first = Cell::new(true);
    run.disturb = Some(Box::new(move |request| {
        let is_slow = reads(request, &sand) && is_first.replace(false);
        is_slow.then_some(Fault::Slow(Duration::from_secs(40)))
    }));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass(20);
    run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
    run.pass(300);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Theirs");
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// If all answers are slow, edits leave nevertheless.
#[test]
fn slow_answers_do_not_hold_up_edits_forever() {
    let (mut run, ids) = at_rest();
    run.disturb = Some(Box::new(|_| Some(Fault::Slow(Duration::from_secs(20)))));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass(300);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine");
}

/// The look for one edit does not count for a later one: what a colleague did in between is not
/// what the user saw. This works today, but nothing else would notice if it did not.
#[test]
fn a_look_from_before_an_edit_does_not_count_for_it() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetImportance(sand, Importance::High));
    run.pass(2);
    run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
    run.submit(Edit::SetTitle(sand, "Mine".into()));
    run.pass(120);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Theirs");
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// Descriptions are looked at once more, as everything should be. No other test notices if not.
#[test]
fn a_description_that_was_held_back_does_not_replace_a_newer_one() {
    let (mut run, ids) = at_rest();
    let sand = ids.sand.clone();
    hold_back(&mut run, move |request| changes(request, &sand));
    run.submit(Edit::SetDescription(run.id(&ids.sand), "Mine".into()));
    run.pass(20);
    describe(&mut run, &ids.sand, "Theirs");
    run.pass(300);
    let task = run.sim.world().task(&ids.sand).unwrap();
    assert_eq!(task.description.unwrap(), "Theirs");
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// The same with a deletion, which takes away what somebody has just written.
#[test]
fn a_deletion_that_was_held_back_does_not_take_a_newer_description_away() {
    let (mut run, ids) = at_rest();
    hold_back(&mut run, |request| matches!(request, Request::DeleteTask { .. }));
    run.submit(Edit::DeleteTask(run.id(&ids.oar_rack)));
    run.pass(20);
    describe(&mut run, &ids.oar_rack, "An hour of work");
    run.pass(300);
    let task = run.sim.world().task(&ids.oar_rack).unwrap();
    assert!(!task.scope.unwrap().is_deleted(), "somebody has just worked on it");
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// The same with linked tasks: the look at the second one is as old as the look at the first.
#[test]
fn a_move_that_was_held_back_does_not_replace_newer_dates_of_a_linked_task() {
    let (mut run, ids) = at_rest();
    let sand = ids.sand.clone();
    hold_back(&mut run, move |request| changes(request, &sand));
    move_both(&mut run, &ids);
    run.pass(20);
    run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    run.pass(600);
    // The first task still moves, and Wrike moves the second one along by as much.
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 31));
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

/// The user moves both tasks and renames the first one while the look at the second one fails.
/// What Wrike did with the move is then judged by the time of the new title.
fn rename_while_the_look_fails(somebody_moves_it: bool) -> (Run, sim::SmallWorld) {
    let (mut run, ids) = at_rest();
    move_both(&mut run, &ids);
    run.pass_until(60, |run| run.sent.iter().any(|sent| changes(&sent.request, &ids.sand)));
    let paint = ids.paint.clone();
    run.disturb = Some(Box::new(move |request| {
        reads(request, &paint).then_some(Fault::ServerError { code: 503, applied: false })
    }));
    run.pass(3);
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Sand it well".into()));
    if somebody_moves_it {
        run.pass(1);
        run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    }
    run.pass(2);
    run.disturb = None;
    run.pass(900);
    (run, ids)
}

#[test]
fn a_new_title_does_not_make_the_dates_of_a_colleague_look_like_a_shift() {
    let (run, ids) = rename_while_the_look_fails(true);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 24));
    assert_eq!(run.attention().len(), 1, "the user is asked");
}

#[test]
fn a_new_title_does_not_make_a_shift_look_like_a_colleague() {
    let (run, ids) = rename_while_the_look_fails(false);
    assert_eq!(run.attention(), [], "nobody else did anything");
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12));
}

/// Twenty linked tasks move by three days, and Wrike shifts what follows a second later. Each
/// date that is sent again moves everything behind it once more.
#[test]
fn a_chain_that_wrike_shifts_late_is_not_written_again_and_again() {
    let (mut run, ids) = at_rest();
    let first = date(2026, 3, 2);
    let mut chain: Vec<Id> = Vec::new();
    for step in 0..20 {
        let id = run.sim.outside().create_task(&ids.dinghy, &format!("Step {step}")).unwrap();
        let day = first.saturating_add(step.days());
        run.sim.outside().set_dates(&id, Dates::span(day, day)).unwrap();
        if let Some(before) = chain.last() {
            run.sim.outside().link(before, &id).unwrap();
        }
        chain.push(id);
    }
    run.step(Input::SyncNow);
    run.pass(1800);
    run.sent.clear();
    run.sim.quirks().cascade_delay = Duration::from_secs(1);
    let calendar = run.view().catalog().unwrap().calendar.clone();
    let tasks = chain.iter().map(|id| run.task(id).unwrap());
    let edits = tasks.map(|task| Edit::SetSchedule(task.id, calendar.move_by(task.schedule, 3)));
    let edits = edits.collect();
    run.try_submit_all(edits).unwrap();
    run.pass(1800);
    assert_eq!(run.attention(), [], "nobody else did anything");
    let mut writes: BTreeMap<&Id, usize> = BTreeMap::new();
    for sent in &run.sent {
        if let Request::UpdateTask { id, .. } = &sent.request {
            *writes.entry(id).or_default() += 1;
        }
    }
    let most = writes.values().max().unwrap();
    assert!(
        *most <= 4,
        "one task was written {most} times, all {}",
        writes.values().sum::<usize>()
    );
}

/// The user gives the title once more, and it arrives. The question about the first one has
/// nothing left to ask, and "use mine" would bring the old title back.
#[test]
fn a_question_ends_when_the_user_has_typed_the_field_again() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    run.offline = true;
    run.submit(Edit::SetTitle(sand, "Mine".into()));
    run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
    go_online(&mut run);
    run.pass(60);
    assert_eq!(run.attention().len(), 1);
    run.submit(Edit::SetTitle(sand, "Mine and theirs".into()));
    run.pass(600);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine and theirs");
    assert_eq!(run.attention(), [], "the user has decided");
}

/// Both tasks have arrived, and the computer is closed before the engine has watched them for 30
/// seconds. What a colleague does the next day has nothing to do with the move.
#[test]
fn a_finished_move_is_not_asked_about_the_next_day() {
    let (mut run, ids) = at_rest();
    move_both(&mut run, &ids);
    run.pass(10);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 12));
    assert_eq!(run.pending(), 0);
    run.step(Input::Activity(Activity::Suspended));
    run.offline = true;
    run.pass(12 * 3600);
    run.sim.outside().set_dates(&ids.paint, days(24)).unwrap();
    run.pass(3600);
    run.step(Input::Activity(Activity::Active));
    go_online(&mut run);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 24));
    assert_eq!(run.attention(), [], "the edit was done yesterday");
}

/// A task and its subtask, which is in a folder as well, are deleted together.
#[test]
fn deleting_a_task_with_its_subtask_asks_nothing() {
    let (mut run, ids) = at_rest();
    let change = TaskChange { add_parents: vec![ids.ideas.clone()], ..TaskChange::default() };
    let in_a_folder = Request::UpdateTask { id: ids.buy_paint.clone(), change };
    run.sim.outside().request(&in_a_folder).unwrap();
    run.pass(300);
    let edits = [&ids.paint, &ids.buy_paint].map(|id| Edit::DeleteTask(run.id(id)));
    run.try_submit_all(edits.to_vec()).unwrap();
    run.pass(900);
    assert_eq!(run.attention(), [], "nobody else did anything");
    let task = run.sim.world().task(&ids.buy_paint).unwrap();
    assert!(task.scope.unwrap().is_deleted());
}

/// Three edits of a task: the status "Doing", high importance and a remark.
fn small_edits(run: &Run, ids: &sim::SmallWorld, task: TaskId) -> [Edit; 3] {
    let view = run.view();
    let catalog = view.catalog().unwrap();
    let mut statuses = catalog.statuses.keys().copied();
    let mut fields = catalog.fields.keys().copied();
    let doing = statuses.find(|id| view.remote_status(*id).unwrap().as_ref() == Some(&ids.doing));
    let remarks = fields.find(|id| view.remote_field(*id).unwrap().as_ref() == Some(&ids.remarks));
    [
        Edit::SetStatus(task, doing.unwrap()),
        Edit::SetImportance(task, Importance::High),
        Edit::SetField(task, remarks.unwrap(), Some(FieldValue::Text("Mine".into()))),
    ]
}

/// The status, importance and first remark that Wrike has.
fn small_values(run: &Run, ids: &sim::SmallWorld) -> (Id, Importance, String) {
    let there = run.sim.world().task(&ids.sand).unwrap();
    let importance = run.task(&ids.sand).unwrap().importance;
    let mut fields = there.custom_fields.unwrap_or_default().into_iter();
    let remark = fields.find(|field| field.id == ids.remarks).and_then(|field| field.value);
    (there.custom_status_id.unwrap(), importance, remark.unwrap_or_default())
}

/// This works today, but no other test and no random run looks at these fields.
#[test]
fn a_newer_status_importance_or_field_of_a_colleague_is_not_replaced() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    run.offline = true;
    for edit in small_edits(&run, &ids, sand) {
        run.submit(edit);
    }
    let change = TaskChange {
        custom_status: Some(ids.done.clone()),
        importance: Some(api::wire::Importance::Low),
        custom_fields: vec![CustomFieldChange::text(ids.remarks.clone(), "Theirs")],
        ..TaskChange::default()
    };
    let theirs = Request::UpdateTask { id: ids.sand.clone(), change };
    run.sim.outside().request(&theirs).unwrap();
    go_online(&mut run);
    run.pass(120);
    assert_eq!(run.attention().len(), 3, "the user is asked about each");
    for item in run.attention() {
        run.resolve(item.id, Resolution::Discard);
    }
    run.pass(120);
    let expected = (ids.done.clone(), Importance::Low, "Theirs".into());
    assert_eq!(small_values(&run, &ids), expected);
}

/// The same for these: Wrike did not take them, and only said that something went wrong.
#[test]
fn a_status_importance_or_field_that_got_lost_is_sent_again() {
    let (mut run, ids) = at_rest();
    let sand = run.id(&ids.sand);
    let is_first = Cell::new(true);
    let id = ids.sand.clone();
    run.disturb = Some(Box::new(move |request| {
        let is_lost = changes(request, &id) && is_first.replace(false);
        is_lost.then_some(Fault::ServerError { code: 500, applied: false })
    }));
    let edits = small_edits(&run, &ids, sand);
    run.try_submit_all(edits.to_vec()).unwrap();
    run.pass(600);
    assert_eq!(run.attention(), []);
    let expected = (ids.doing.clone(), Importance::High, "Mine".into());
    assert_eq!(small_values(&run, &ids), expected);
}

/// The user moves two linked tasks, then the first one once more, so that the second one follows.
/// Meanwhile they drag the second one and take that back before it is sent. Then it still follows,
/// and does not go back to where it was put first.
#[test]
fn a_drag_that_was_taken_back_does_not_bring_older_dates_back() {
    let (mut run, ids) = at_rest();
    move_both(&mut run, &ids);
    run.pass(10);
    let paint = ids.paint.clone();
    hold_back(&mut run, move |request| changes(request, &paint));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(16)));
    let drag = run.submit(Edit::SetSchedule(run.id(&ids.paint), planned(24)));
    run.pass(20);
    run.undo(drag.undo);
    run.pass(600);
    assert_eq!(start_of(&run, &ids.sand), date(2026, 3, 16));
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 19), "it follows by five days");
    assert_eq!(run.attention(), []);
}
