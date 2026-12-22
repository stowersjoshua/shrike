//! What becomes of the user's edits.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::time::Duration;

use api::request::{Dates, TaskChange};
use api::{Id, Request};
use common::Run;
use jiff::civil::date;
use model::{
    Edit, Importance, LinkKind, NewTask, Problem, Resolution, Schedule, SyncPhase, SyncState,
};
use sim::{Entity, Fault, LastParent};
use sync::{Activity, Input};

fn new_task(run: &Run, title: &str, folder: &Id) -> Edit {
    Edit::CreateTask(NewTask {
        title: title.into(),
        folder: run.view().folder_by_remote(folder).unwrap(),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![],
        importance: Importance::Normal,
        description: String::new(),
    })
}

fn planned(from: i8, to: i8) -> Schedule {
    Schedule::Planned {
        start: date(2026, 3, from).at(9, 0, 0, 0),
        due: date(2026, 3, to).at(17, 0, 0, 0),
        duration: 480,
        work_on_weekends: false,
    }
}

/// The changes that were sent for a task.
fn changes(run: &Run, id: &Id) -> Vec<TaskChange> {
    run.sent
        .iter()
        .filter_map(|sent| match &sent.request {
            Request::UpdateTask { id: changed, change } if changed == id => Some(change.clone()),
            _ => None,
        })
        .collect()
}

fn count(run: &Run, is_it: impl Fn(&Request) -> bool) -> usize {
    run.sent.iter().filter(|sent| is_it(&sent.request)).count()
}

fn is_create(request: &Request) -> bool {
    matches!(request, Request::CreateTask { .. })
}

fn is_comment(request: &Request) -> bool {
    matches!(request, Request::CreateComment { .. })
}

fn comments_with(run: &Run, text: &str) -> usize {
    let comments = run.sim.world().comments();
    comments.iter().filter(|comment| comment.text.as_deref() == Some(text)).count()
}

#[test]
fn an_edit_shows_at_once_and_arrives_within_seconds() {
    let (mut run, ids) = Run::small();
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    let shown = run.task(&ids.sand).unwrap();
    assert_eq!((shown.title.as_str(), shown.sync), ("Sand it well", SyncState::Pending));
    run.pass(3);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand it well");
    assert_eq!(run.task(&ids.sand).unwrap().sync, SyncState::Synced);
}

#[test]
fn edits_of_one_task_share_a_request() {
    let (mut run, ids) = Run::small();
    let sand = run.id(&ids.sand);
    run.offline = true;
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    run.submit(Edit::SetImportance(sand, Importance::High));
    run.submit(Edit::SetSchedule(sand, planned(9, 10)));
    run.pass(60);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(10);
    assert_eq!(changes(&run, &ids.sand).len(), 1);
    run.settle();
    run.check();
}

#[test]
fn one_refused_edit_does_not_take_the_others_down() {
    let (mut run, ids) = Run::small();
    run.sim.quirks().foreign_status_refused = true;
    let sand = run.id(&ids.sand);
    let status = {
        let view = run.view();
        let catalog = view.catalog().unwrap();
        let known = catalog.statuses.keys().copied();
        let is_it = |id: &model::StatusId| {
            view.remote_status(*id).unwrap().as_ref() == Some(&ids.completed)
        };
        known.into_iter().find(is_it).unwrap()
    };
    run.offline = true;
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    run.submit(Edit::SetStatus(sand, status));
    run.pass(5);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(30);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand it well");
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.edit, Edit::SetStatus(..)));
    assert!(matches!(item.problem, Problem::Rejected { .. }));
}

#[test]
fn a_description_that_comes_back_in_another_form_is_no_conflict() {
    let (mut run, ids) = Run::small();
    run.sim.quirks().rewrites_html = true;
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetDescription(sand, "It's <b>2 + 2 = 4</b>".into()));
    run.pass(30);
    // The answer is lost this time, so the text has to be recognized.
    run.sim.faults().next_write(Fault::AnswerLost);
    run.submit(Edit::SetDescription(sand, "It's <b>3 + 3 = 6</b> \"now\"".into()));
    run.pass(300);
    assert_eq!(changes(&run, &ids.sand).len(), 2);
    assert!(run.attention().is_empty());
    assert_eq!(run.pending(), 0);
    run.settle();
    run.check();
}

#[test]
fn a_task_is_never_without_a_folder_while_it_moves() {
    let (mut run, ids) = Run::small();
    run.sim.quirks().last_parent = sim::LastParent::ToBin;
    let sand = run.id(&ids.sand);
    let folder = |id: &Id| run.view().folder_by_remote(id).unwrap().unwrap();
    let (from, to) = (folder(&ids.dinghy), folder(&ids.garden));
    run.submit(Edit::RemoveFolder(sand, from));
    run.submit(Edit::AddFolder(sand, to));
    run.pass(30);
    run.settle();
    let task = run.sim.world().task(&ids.sand).unwrap();
    // The first edit may leave before the second one is made. Then it is the user who decides.
    let is_there = task.parent_ids == Some(vec![ids.garden.clone()]);
    assert!(is_there || !run.attention().is_empty());
    run.check();
}

#[test]
fn cap_offline_edits__restart_keeps_edits_and_sends_them_later() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    let Edit::CreateTask(mut new) = new_task(&run, "Buy varnish", &ids.dinghy) else {
        unreachable!()
    };
    new.schedule = planned(9, 10);
    let created = run.submit(Edit::CreateTask(new)).created[0];
    run.submit(Edit::AddLink {
        predecessor: sand,
        successor: created,
        kind: LinkKind::FinishToStart,
        lag: 0,
    });
    run.pass(40);
    assert_eq!(run.status().phase, SyncPhase::Offline);
    for _ in 0..3 {
        run.crash();
        run.pass(20);
        assert_eq!(run.task(&ids.sand).unwrap().title, "Sand it well");
        assert_eq!(run.view().task(created).unwrap().unwrap().title, "Buy varnish");
        assert_eq!(run.pending(), 3);
    }
    run.offline = false;
    run.pass(6 * 60);
    assert_eq!(run.pending(), 0);
    assert_eq!(run.status().phase, SyncPhase::Idle);
    assert_eq!(run.sim.world().dependencies().len(), 3);
    run.settle();
    run.check();
}

#[test]
fn cap_offline_edits__conflict_offers_both_values() {
    for how in [Resolution::UseMine, Resolution::Discard] {
        let (mut run, ids) = Run::small();
        let sand = run.id(&ids.sand);
        run.offline = true;
        run.submit(Edit::SetTitle(sand, "Mine".into()));
        run.sim.outside().set_title(&ids.sand, "Theirs").unwrap();
        run.pass(600);
        run.offline = false;
        run.step(Input::Network(true));
        run.pass(30);

        assert!(changes(&run, &ids.sand).is_empty(), "nothing is overwritten");
        assert_eq!(run.task(&ids.sand).unwrap().title, "Theirs");
        let [item] = run.attention().try_into().unwrap();
        let both = Problem::Conflict { mine: "Mine".into(), theirs: "Theirs".into() };
        assert_eq!(item.problem, both);

        run.resolve(item.id, how);
        run.pass(30);
        let title = run.sim.world().task(&ids.sand).unwrap().title.unwrap();
        assert_eq!(title, if how == Resolution::UseMine { "Mine" } else { "Theirs" });
        assert!(run.attention().is_empty());
        run.settle();
        run.check();
    }
}

#[test]
fn changes_of_different_things_are_no_conflict() {
    let (mut run, ids) = Run::small();
    let sand = run.id(&ids.sand);
    run.offline = true;
    run.submit(Edit::SetTitle(sand, "Mine".into()));
    run.submit(Edit::AddAssignee(sand, run.view().catalog().unwrap().me.unwrap()));
    let when = Dates::span(date(2026, 3, 9), date(2026, 3, 10));
    run.sim.outside().set_dates(&ids.sand, when).unwrap();
    run.pass(600);
    run.offline = false;
    run.settle();
    assert!(run.attention().is_empty());
    let task = run.sim.world().task(&ids.sand).unwrap();
    assert_eq!(task.title.unwrap(), "Mine");
    assert_eq!(task.dates.unwrap().start.unwrap().date(), date(2026, 3, 9));
    run.check();
}

#[test]
fn an_edit_of_a_deleted_task_waits_for_the_user() {
    let (mut run, ids) = Run::small();
    let sand = run.id(&ids.sand);
    run.offline = true;
    run.submit(Edit::SetTitle(sand, "Mine".into()));
    run.sim.outside().delete_task(&ids.sand).unwrap();
    run.pass(60);
    run.offline = false;
    run.settle();
    let [item] = run.attention().try_into().unwrap();
    assert_eq!(item.problem, Problem::TaskGone);
    // "Use mine" brings the task back first.
    run.resolve(item.id, Resolution::UseMine);
    run.settle();
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine");
    assert_eq!(run.task(&ids.sand).unwrap().title, "Mine");
    run.check();
}

#[test]
fn cap_offline_edits__no_duplicates_whatever_became_of_the_create() {
    let late = Fault::AppliedLate(Duration::from_secs(18));
    let error = Fault::ServerError { code: 500, applied: true };
    let page = Fault::HtmlPage { code: 502, applied: false };
    for fault in [Fault::AnswerLost, Fault::RequestLost, late, error, page] {
        for list_delay in [0, 10] {
            let (mut run, ids) = Run::small();
            run.sim.quirks().list_delay = Duration::from_secs(list_delay);
            run.sim.faults().next_write(fault);
            run.submit(new_task(&run, "Buy varnish", &ids.dinghy));
            run.pass(240);
            let was_applied = !matches!(fault, Fault::RequestLost | Fault::HtmlPage { .. });
            let times = count(&run, is_create);
            assert_eq!(times, if was_applied { 1 } else { 2 }, "{fault:?}");
            assert_eq!(run.sim.log().created(Entity::Task).len(), 1, "{fault:?}");
            assert_eq!(run.pending(), 0);
            run.settle();
            run.check();
        }
    }
}

#[test]
fn a_crash_while_sending_is_checked_before_anything_is_sent_again() {
    let (mut run, ids) = Run::small();
    run.submit(new_task(&run, "Buy varnish", &ids.dinghy));
    run.pass_until(5, |run| count(run, is_create) == 1);
    run.crash();
    run.pass(180);
    assert_eq!(count(&run, is_create), 1);
    assert_eq!(run.sim.log().created(Entity::Task).len(), 1);
    assert_eq!(run.pending(), 0);
    run.settle();
    run.check();
}

#[test]
fn what_wrike_moves_after_an_edit_is_read_and_is_no_conflict() {
    let (mut run, ids) = Run::small();
    let (sand, paint) = (run.id(&ids.sand), run.id(&ids.paint));
    run.offline = true;
    run.submit(Edit::SetSchedule(sand, planned(10, 12)));
    // The user also moves the task that waits for it, before Wrike could react to the first edit.
    run.submit(Edit::SetSchedule(paint, planned(18, 19)));
    run.pass(5);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(20);
    assert!(run.attention().is_empty(), "{:#?}", run.attention());
    assert_eq!(run.pending(), 0);
    let start = |run: &Run, id| run.sim.world().task(id).unwrap().dates.unwrap().start;
    assert_eq!(start(&run, &ids.sand).unwrap().date(), date(2026, 3, 10));
    assert_eq!(start(&run, &ids.paint).unwrap().date(), date(2026, 3, 18));
    run.settle();
    run.check();
}

#[test]
fn dependent_tasks_are_shown_right_after_a_move() {
    let (mut run, ids) = Run::small();
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(4);
    let paint = run.task(&ids.paint).unwrap();
    assert!(paint.schedule.start().unwrap() > date(2026, 3, 12), "{:?}", paint.schedule);
}

#[test]
fn a_deleted_task_can_be_brought_back() {
    let (mut run, ids) = Run::small();
    let receipt = run.submit(Edit::DeleteTask(run.id(&ids.paint)));
    run.pass(20);
    assert!(run.task(&ids.paint).is_none());
    assert!(run.sim.world().task(&ids.paint).unwrap().scope.unwrap().is_deleted());
    assert!(run.undo(receipt.undo));
    // At once an edit on top, which must wait for the task to be back.
    run.submit(Edit::SetTitle(run.id(&ids.paint), "Paint it blue".into()));
    run.pass(60);
    assert_eq!(run.task(&ids.paint).unwrap().title, "Paint it blue");
    run.settle();
    assert!(run.attention().is_empty());
    run.check();
}

#[test]
fn a_change_that_is_not_saved_after_many_attempts_is_reported() {
    let (mut run, ids) = Run::small();
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    for _ in 0..200 {
        run.sim.faults().next_write(Fault::RequestLost);
        run.pass(60);
        if !run.attention().is_empty() {
            break;
        }
    }
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Rejected { .. }));
    assert_eq!(item.edit, Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
}

fn say(run: &mut Run, ids: &sim::SmallWorld, text: &str) -> model::Receipt {
    let task = run.id(&ids.sand);
    run.submit(Edit::AddComment { task, markup: text.into(), reply_to: None })
}

#[test]
fn cap_comments__maybe_sent_is_found_if_it_arrived() {
    let (mut run, ids) = Run::small();
    run.sim.faults().next_write(Fault::AnswerLost);
    say(&mut run, &ids, "Which varnish?");
    run.pass(180);
    assert!(run.attention().is_empty());
    assert_eq!(run.pending(), 0);
    assert_eq!(count(&run, is_comment), 1);
    assert_eq!(comments_with(&run, "Which varnish?"), 1);
}

#[test]
fn cap_comments__maybe_sent_asks_before_sending_again() {
    let (mut run, ids) = Run::small();
    run.sim.faults().next_write(Fault::RequestLost);
    say(&mut run, &ids, "Which varnish?");
    run.pass(3600);
    assert_eq!(count(&run, is_comment), 1, "never by itself");
    let [item] = run.attention().try_into().unwrap();
    assert_eq!(item.problem, Problem::MaybeSent);
    run.resolve(item.id, Resolution::UseMine);
    run.pass(60);
    assert_eq!(comments_with(&run, "Which varnish?"), 1);
    assert!(run.attention().is_empty());
}

#[test]
fn cap_comments__maybe_sent_is_checked_once_more_when_the_user_says_send() {
    let (mut run, ids) = Run::small();
    run.sim.faults().next_write(Fault::RequestLost);
    say(&mut run, &ids, "Which varnish?");
    run.pass(300);
    let [item] = run.attention().try_into().unwrap();
    // It turns up after all, for example because the user wrote it again in Wrike.
    let sand = ids.sand.clone();
    run.sim.outside().as_person(&ids.me).comment(&sand, "Which varnish?").unwrap();
    run.resolve(item.id, Resolution::UseMine);
    run.pass(120);
    assert_eq!(count(&run, is_comment), 1);
    assert_eq!(comments_with(&run, "Which varnish?"), 1);
    assert_eq!(run.pending(), 0);
}

#[test]
fn the_same_comment_twice_is_two_comments() {
    let (mut run, ids) = Run::small();
    say(&mut run, &ids, "Done");
    say(&mut run, &ids, "Done");
    run.pass_until(30, |run| count(run, is_comment) == 1);
    // The second one gets lost, and must not be taken for the first one.
    run.sim.faults().next_write(Fault::RequestLost);
    run.pass(300);
    assert_eq!(comments_with(&run, "Done"), 1);
    let [item] = run.attention().try_into().unwrap();
    assert_eq!(item.problem, Problem::MaybeSent);
}

#[test]
fn a_comment_can_be_taken_back_for_a_moment() {
    let (mut run, ids) = Run::small();
    let receipt = say(&mut run, &ids, "Oops");
    run.pass(3);
    assert!(run.undo(receipt.undo));
    run.pass(60);
    assert_eq!(count(&run, is_comment), 0);
}

#[test]
fn many_offline_edits_arrive_in_order() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    let mut parent = None;
    for number in 0..40 {
        let Edit::CreateTask(mut new) = new_task(&run, &format!("Step {number}"), &ids.dinghy)
        else {
            unreachable!()
        };
        new.parent = parent;
        parent = run.submit(Edit::CreateTask(new)).created.first().copied();
    }
    run.pass(60);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(120);
    assert_eq!(run.pending(), 0);
    assert_eq!(run.sim.log().created(Entity::Task).len(), 40);
    run.settle();
    run.check();
}

/// Whether something was created takes two questions, and the computer can sleep in between.
#[test]
fn the_search_for_a_new_task_ends_after_a_long_break() {
    for awake in 58..64 {
        let (mut run, ids) = Run::small();
        run.sim.faults().next_write(Fault::RequestLost);
        let edit = new_task(&run, "Sew a sail", &ids.dinghy);
        run.submit(edit);
        run.pass(awake);
        run.step(Input::Activity(Activity::Suspended));
        run.pass(15 * 60);
        run.step(Input::Activity(Activity::Active));
        run.pass(90);
        run.check();
        run.check_budget();
        let tasks = run.sim.world().tasks();
        let made = tasks.iter().filter(|task| task.title.as_deref() == Some("Sew a sail"));
        assert_eq!(made.count(), 1, "{awake}");
    }
}

/// The answer to the create is lost, and somebody removes the task before we look for it.
#[test]
fn a_new_task_is_made_again_only_if_nothing_is_left_of_it() {
    for erased in [false, true] {
        let (mut run, ids) = Run::small();
        run.sim.faults().next_write(Fault::AnswerLost);
        let edit = new_task(&run, "Sew a sail", &ids.dinghy);
        run.submit(edit);
        run.offline = true;
        let first = run.sim.log().created(Entity::Task)[0].clone();
        if erased {
            run.sim.outside().erase_task(&first).unwrap();
        } else {
            run.sim.outside().delete_task(&first).unwrap();
        }
        run.pass(60);
        run.settle();
        run.check();
        assert_eq!(run.sim.log().created(Entity::Task).len(), 1 + usize::from(erased));
        let is_there = |task: &api::wire::Task| task.title.as_deref() == Some("Sew a sail");
        assert_eq!(run.sim.world().tasks().iter().filter(|task| is_there(task)).count(), 1);
    }
}

/// Wrike does not say what became of the subtasks of a deleted task.
#[test]
fn subtasks_are_right_after_other_edits_and_a_deletion() {
    let (mut run, ids) = Run::small();
    run.sim.quirks().delete_takes_subtasks = false;
    run.offline = true;
    let paint = run.id(&ids.paint);
    let comment = "Wait for dry weather".to_owned();
    run.submit(Edit::AddComment { task: paint, markup: comment, reply_to: None });
    run.submit(Edit::SetTitle(paint, "Paint it blue".into()));
    run.submit(Edit::DeleteTask(paint));
    run.pass(60);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(60);
    assert!(run.task(&ids.paint).is_none());
    run.check();
}

/// The user cannot know that a subtask was erased, and deleting its parent hides it from us.
#[test]
fn an_erased_subtask_of_a_deleted_task_is_removed_too() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    run.sim.outside().erase_task(&ids.buy_paint).unwrap();
    let paint = run.id(&ids.paint);
    run.submit(Edit::DeleteTask(paint));
    run.pass(60);
    run.settle();
    assert!(run.task(&ids.buy_paint).is_none());
    run.check();
}

#[test]
fn subtasks_are_right_when_two_people_delete_their_parent() {
    for takes_subtasks in [false, true] {
        let (mut run, ids) = Run::small();
        run.sim.quirks().delete_takes_subtasks = takes_subtasks;
        run.offline = true;
        run.sim.outside().delete_task(&ids.paint).unwrap();
        let paint = run.id(&ids.paint);
        run.submit(Edit::DeleteTask(paint));
        run.crash();
        run.settle();
        assert_eq!(run.task(&ids.buy_paint).is_none(), takes_subtasks);
        run.check();
    }
}

/// Wrike may delete a task that leaves its last folder.
#[test]
fn subtasks_are_right_when_their_parent_loses_its_last_place() {
    for last_parent in [LastParent::ToBin, LastParent::ToRoot, LastParent::Refused] {
        let (mut run, ids) = Run::small();
        run.sim.quirks().delete_takes_subtasks = false;
        run.sim.quirks().last_parent = last_parent;
        let paint = run.id(&ids.paint);
        let dinghy = run.view().folder_by_remote(&ids.dinghy).unwrap().unwrap();
        run.submit(Edit::RemoveFolder(paint, dinghy));
        run.pass(60);
        while let Some(item) = run.attention().first() {
            run.resolve(item.id, Resolution::Discard);
        }
        run.settle();
        run.check();
    }
}
