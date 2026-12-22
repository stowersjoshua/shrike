//! Something fails for long. Everything else must go on, and the user must be told the truth.

#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use api::{Id, Request};
use common::Run;
use model::{Edit, Problem, Resolution};
use sim::Fault;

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
