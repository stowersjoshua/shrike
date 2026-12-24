//! Something fails for long. Everything else must go on, and the user must be told the truth.

#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use api::{Id, Request};
use common::Run;
use model::{Edit, Problem, Resolution};
use sim::{Fault, Sim};
use sync::Options;

const BROKEN: Fault = Fault::ServerError { code: 500, applied: false };

/// Wrike answers 500 whenever this task is asked for by its id.
fn break_task(run: &mut Run, bad: &Id) {
    let bad = bad.clone();
    run.disturb = Some(Box::new(move |request| match request {
        Request::GetTasks { ids, .. } if ids.contains(&bad) => Some(BROKEN),
        _ => None,
    }));
}

#[test]
fn an_edit_of_a_task_that_wrike_cannot_show_is_given_back_with_a_reason() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    break_task(&mut run, &ids.beans);
    run.submit(Edit::SetTitle(run.id(&ids.beans), "Plant peas".into()));
    run.pass(20 * 60);
    assert_eq!((run.pending(), run.attention().len()), (1, 0), "it may pass");
    run.pass(40 * 60);
    let waiting = run.attention();
    assert_eq!((run.pending(), waiting.len()), (0, 1));
    let Problem::Rejected { message } = &waiting[0].problem else { panic!("{waiting:?}") };
    assert!(message.contains("not sent"), "{message}");

    // Trying again means trying.
    run.resolve(waiting[0].id, Resolution::UseMine);
    run.pass(60);
    assert_eq!((run.pending(), run.attention().len()), (1, 0));
    run.disturb = None;
    run.pass(6 * 60);
    assert_eq!(run.sim.world().task(&ids.beans).unwrap().title.unwrap(), "Plant peas");
}

/// The request with an edit is lost, and Wrike cannot show the task for long, so the edit is given
/// back. By then the user has made another one, and a colleague has changed the same thing. The user
/// has not seen that, so nothing may replace it without asking.
#[test]
fn an_edit_that_is_given_back_does_not_let_the_next_one_replace_what_a_colleague_wrote() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let beans = run.id(&ids.beans);
    run.sim.faults().next_write(Fault::RequestLost);
    run.submit(Edit::SetTitle(beans, "Plant peas".into()));
    run.pass_until(60, |run| run.edits()[0].state == store::IntentState::Uncertain);
    break_task(&mut run, &ids.beans);
    run.submit(Edit::SetTitle(beans, "Plant leeks".into()));
    run.sim.outside().set_title(&ids.beans, "Plant kale").unwrap();
    run.pass_until(3 * 3600, |run| !run.attention().is_empty());
    run.disturb = None;
    run.pass(3600);
    assert_eq!(run.sim.world().task(&ids.beans).unwrap().title.unwrap(), "Plant kale");
    let waiting = run.attention();
    let theirs = |item: &model::AttentionItem| matches!(item.problem, Problem::Conflict { .. });
    assert!(waiting.iter().any(theirs), "{waiting:?}");
    let last = waiting.iter().find(|item| theirs(item)).unwrap().id;
    assert!(run.resolve(last, Resolution::UseMine));
    run.pass(60);
    assert_eq!(run.sim.world().task(&ids.beans).unwrap().title.unwrap(), "Plant leeks");
}

/// Wrike as a whole does not answer for hours. That is no reason to give up on an edit.
#[test]
fn an_edit_waits_as_long_as_wrike_does_not_answer_at_all() {
    let (mut run, ids) = Run::small();
    run.disturb = Some(Box::new(|_| Some(BROKEN)));
    run.submit(Edit::SetTitle(run.id(&ids.beans), "Plant peas".into()));
    run.pass(5 * 3600);
    run.disturb = None;
    run.pass(10 * 60);
    assert_eq!(run.attention(), []);
    assert_eq!(run.sim.world().task(&ids.beans).unwrap().title.unwrap(), "Plant peas");
}

/// Reading tasks by id does not work at all, but everything else does.
#[test]
fn an_endpoint_that_fails_is_not_asked_again_and_again() {
    let mut run = Run::fast(sim::Sim::generated(3, 1500), sync::Options::new(1));
    run.pass(300);
    let ids: Vec<Id> = run.sim.world().tasks().into_iter().map(|task| task.id).take(600).collect();
    run.disturb =
        Some(Box::new(|request| matches!(request, Request::GetTasks { .. }).then_some(BROKEN)));
    run.sent.clear();
    for id in ids {
        if let Some(task) = run.task(&id) {
            run.submit(Edit::SetTitle(task.id, format!("{} again", task.title)));
        }
    }
    run.pass(20 * 60);
    let asked = common::count(&run, |request| matches!(request, Request::GetTasks { .. }));
    assert!(asked < 300, "{asked} requests in 20 minutes");
    run.disturb = None;
    run.pass(20 * 60);
    assert_eq!((run.pending(), run.attention().len()), (0, 0));
}

#[test]
fn reference_data_that_fails_does_not_stop_everything() {
    let (sim, ids) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    run.crash();
    run.disturb = Some(Box::new(|r| matches!(r, Request::ListColors).then_some(BROKEN)));
    run.crash();
    run.pass(6 * 3600);
    assert!(run.view().task_by_remote(&ids.sand).unwrap().is_some(), "no task after six hours");
}

#[test]
fn a_task_that_wrike_cannot_show_does_not_hold_back_other_edits() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let bad = ids.beans.clone();
    run.disturb = Some(Box::new(move |r| match r {
        Request::GetTasks { ids, .. } if ids.contains(&bad) => Some(BROKEN),
        _ => None,
    }));
    run.submit(Edit::SetTitle(run.id(&ids.beans), "Plant peas".into()));
    run.pass(600);
    let mut waits = Vec::new();
    for round in 0..12 {
        let wanted = format!("Sand it {round}");
        run.submit(Edit::SetTitle(run.id(&ids.sand), wanted.clone()));
        let from = run.sim.now();
        for _ in 0..3600 {
            if run.sim.world().task(&ids.sand).unwrap().title.as_ref() == Some(&wanted) {
                break;
            }
            run.pass(1);
        }
        waits.push(run.sim.now().as_second() - from.as_second());
        run.pass(200);
    }
    assert!(waits.iter().all(|wait| *wait < 30), "{waits:?}");
}
