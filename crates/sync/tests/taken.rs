//! Wrike says yes to an edit, but its answer still shows the old value.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use api::request::TaskChange;
use api::{Id, Reply, Request};
use common::{Run, count};
use model::{Edit, Importance, Problem, Resolution};
use store::IntentState;

/// Wrike ignores new titles of this task, as it does without a word if the user may not change
/// something, and carries out the rest.
fn ignore_titles(run: &mut Run, task: &Id) {
    let old = run.sim.world().task(task).unwrap().title;
    let task = task.clone();
    // The simulated Wrike does take it, so it is put back whenever somebody looks.
    run.rewrite = Some(Box::new(move |_, reply| match reply {
        Reply::Tasks(mut page) => {
            for shown in page.items.iter_mut().filter(|shown| shown.id == task) {
                if shown.title.is_some() {
                    shown.title.clone_from(&old);
                }
            }
            Reply::Tasks(page)
        }
        reply => reply,
    }));
}

fn title_changes(run: &Run) -> usize {
    count(run, |request| {
        matches!(request, Request::UpdateTask { change: TaskChange { title: Some(_), .. }, .. })
    })
}

#[test]
fn an_edit_that_wrike_ignores_is_given_back() {
    let (mut run, ids) = Run::small();
    ignore_titles(&mut run, &ids.sand);
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetTitle(sand, "Mine".into()));
    run.submit(Edit::SetImportance(sand, Importance::Low));
    run.pass(5);
    assert_eq!(run.pending(), 1, "only the title is in doubt");
    assert_eq!(run.edits()[1].state, IntentState::Acknowledged);
    run.pass(300);
    assert_eq!(run.pending(), 0);
    let given_back = run.attention();
    assert_eq!(given_back.len(), 1);
    let Problem::Rejected { message } = &given_back[0].problem else { panic!("{given_back:?}") };
    assert!(message.contains("kept the old value"), "{message}");
    assert_eq!(title_changes(&run), 2);
    assert_ne!(run.task(&ids.sand).unwrap().title, "Mine", "it is not shown as if it were true");

    // The user got the right to change it, and tries again.
    run.rewrite = None;
    let change =
        TaskChange { title: Some(run.task(&ids.sand).unwrap().title), ..Default::default() };
    let old = Request::UpdateTask { id: ids.sand.clone(), change };
    run.sim.outside().request(&old).unwrap();
    assert!(run.resolve(run.edits()[0].id, Resolution::UseMine));
    run.pass(120);
    assert_eq!(title_changes(&run), 3);
    assert_eq!((run.pending(), run.attention().len()), (0, 0));
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.as_deref(), Some("Mine"));
}

/// The answer was only older than the change. Nothing is sent again, and the user hears nothing.
#[test]
fn an_answer_that_lags_behind_is_no_refusal() {
    let (mut run, ids) = Run::small();
    ignore_titles(&mut run, &ids.sand);
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass(3);
    run.rewrite = None;
    assert_eq!(run.task(&ids.sand).unwrap().title, "Mine");
    run.pass(30);
    assert_eq!((run.pending(), run.attention().len()), (0, 0));
    assert_eq!(title_changes(&run), 1);
}

/// Wrike says 200 but keeps the old value.
#[test]
fn a_title_that_wrike_did_not_take_does_not_count_as_done() {
    let (mut run, ids) = Run::small();
    let old = run.sim.world().task(&ids.sand).unwrap().title;
    run.rewrite = Some(Box::new(move |request, reply| match (request, reply) {
        (Request::UpdateTask { .. }, Reply::Tasks(mut page)) => {
            page.items[0].title.clone_from(&old);
            Reply::Tasks(page)
        }
        (_, reply) => reply,
    }));
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass(5);
    let is_noticed = run.pending() > 0 || !run.attention().is_empty();
    assert!(is_noticed, "the edit counts as done: {:?}", run.edits()[0].state);
}
