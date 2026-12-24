//! The comments of a task, with replies that Wrike may leave out of the list.

#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]
#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::time::Duration;

use api::request::{CommentTarget, CommentText};
use api::{Id, Reply, Request};
use common::{Run, count};
use model::Edit;
use sim::{Fault, Sim};
use sync::{Input, Options};

const BROKEN: Fault = Fault::ServerError { code: 500, applied: false };

fn reply(sim: &mut Sim, to: &Id, text: &str) -> Id {
    let on = CommentTarget::Comment(to.clone());
    let comment = CommentText { text: text.into(), plain_text: Some(true) };
    match sim.outside().request(&Request::CreateComment { on, comment }).unwrap() {
        Reply::Comments(c) => c[0].id.clone(),
        _ => unreachable!(),
    }
}

fn comments(run: &Run, task: &Id) -> Vec<String> {
    let detail = run.view().detail(run.id(task)).unwrap().unwrap();
    detail.comments.into_iter().map(|c| c.markup).collect()
}

/// Replies come apart, and the user looks at another task before they are there.
#[test]
fn replies_are_loaded_although_the_user_looked_away() {
    for looks_away in [false, true] {
        let (mut sim, ids) = Sim::small();
        sim.quirks().replies_in_item_comments = false;
        let root = sim.outside().comment(&ids.sand, "Question").unwrap();
        reply(&mut sim, &root, "Answer");
        // Older than the week that is read by itself.
        sim.advance(Duration::from_secs(9 * 24 * 3600));
        let mut run = Run::new(sim, Options::new(1));
        run.pass(120);
        run.open(&ids.sand);
        if looks_away {
            run.pass_until(20, |run| {
                run.view().detail(run.id(&ids.sand)).unwrap().unwrap().complete
            });
            run.open(&ids.beans);
        }
        run.pass(60);
        for _ in 0..3 {
            run.open(&ids.sand);
            run.step(Input::SyncNow);
            run.pass(600);
        }
        let have = comments(&run, &ids.sand);
        assert!(have.contains(&"Answer".to_owned()), "looks away: {looks_away}, {have:?}");
    }
}

/// The user reads one task and writes a comment on another one.
#[test]
fn replies_stay_when_two_lists_of_comments_overlap() {
    let (mut sim, ids) = Sim::small();
    sim.quirks().replies_in_item_comments = false;
    for task in [&ids.sand, &ids.beans] {
        let root = sim.outside().comment(task, "Question").unwrap();
        reply(&mut sim, &root, "Answer");
    }
    sim.advance(Duration::from_secs(9 * 24 * 3600));
    let mut run = Run::new(sim, Options::new(1));
    run.pass(120);
    for task in [&ids.beans, &ids.sand] {
        run.open(task);
        run.pass(60);
        assert!(comments(&run, task).contains(&"Answer".to_owned()));
    }
    let mut lost = Vec::new();
    // The comment is written at any moment while the other list is being read.
    for round in 0..40 {
        let edit = Edit::AddComment {
            task: run.id(&ids.beans),
            markup: format!("Note {round}"),
            reply_to: None,
        };
        run.submit(edit);
        run.pass(7 + round % 5);
        if !comments(&run, &ids.beans).contains(&"Answer".to_owned()) {
            lost.push(round);
        }
    }
    run.step(Input::SyncNow);
    run.open(&ids.beans);
    run.pass(600);
    let have = comments(&run, &ids.beans);
    assert!(have.contains(&"Answer".to_owned()), "lost since {:?}: {have:?}", lost.first());
}

/// One comment cannot be read.
#[test]
fn one_comment_does_not_stop_the_comments_of_other_tasks() {
    let (mut run, ids) = Run::small();
    run.open(&ids.sand);
    run.pass(30);
    let by_kim = |c: &api::wire::Comment| c.author_id.as_ref() == Some(&ids.kim);
    let comment = run.sim.world().comments().into_iter().find(by_kim).unwrap().id;
    // Kim deletes one, so it is missing in the list and asked for by id.
    run.sim.outside().request(&Request::DeleteComment { id: comment }).unwrap();
    run.disturb = Some(Box::new(|r| matches!(r, Request::GetComments { .. }).then_some(BROKEN)));
    run.pass(60);
    let task = &ids.beans;
    run.open(task);
    run.pass(10);
    run.sim.outside().comment(task, "Which beans?").unwrap();
    // Older than what the check for new comments sees does not matter here: look at requests.
    run.sent.clear();
    run.pass(3600);
    let asked = count(&run, |r| matches!(r, Request::ListComments { .. }));
    assert!(asked > 0, "the comments of the open task were not asked for in an hour");
}

/// The same comment does not hold up the rest of its own task either, and it stays.
#[test]
fn one_comment_does_not_stop_the_others_of_its_task() {
    let (mut run, ids) = Run::small();
    run.open(&ids.sand);
    run.pass(30);
    let old = comments(&run, &ids.sand);
    let by_kim = |c: &api::wire::Comment| c.author_id.as_ref() == Some(&ids.kim);
    let comment = run.sim.world().comments().into_iter().find(by_kim).unwrap().id;
    run.sim.outside().request(&Request::DeleteComment { id: comment }).unwrap();
    // The account's list of new comments fails too, so only the list of the task has the new one.
    run.disturb = Some(Box::new(|request| {
        let fails = matches!(request, Request::GetComments { .. } | Request::ListRecentComments(_));
        fails.then_some(BROKEN)
    }));
    run.sim.outside().comment(&ids.sand, "Any news?").unwrap();
    run.pass(120);
    let have = comments(&run, &ids.sand);
    assert!(have.contains(&"Any news?".to_owned()), "{have:?}");
    assert!(old.iter().all(|text| have.contains(text)), "nobody knows that one is gone: {have:?}");
    run.sent.clear();
    run.pass(600);
    let asked = count(&run, |request| matches!(request, Request::GetComments { .. }));
    assert!(asked < 10, "{asked} requests in ten minutes for a comment that cannot be read");
    run.disturb = None;
    run.pass(900);
    assert_eq!(comments(&run, &ids.sand).len(), old.len(), "one is new and one is gone");
}

/// While a task is in the recycle bin, Wrike does not show its comments by id. They are not gone.
#[test]
fn replies_come_back_with_a_task_that_was_deleted_for_a_while() {
    for age in [9 * 24 * 3600, 60] {
        let (mut sim, ids) = Sim::small();
        sim.quirks().replies_in_item_comments = false;
        let root = sim.outside().comment(&ids.sand, "Question").unwrap();
        reply(&mut sim, &root, "Answer");
        sim.advance(Duration::from_secs(age));
        let mut run = Run::new(sim, Options::new(1));
        run.pass(120);
        run.open(&ids.sand);
        run.pass(60);
        assert!(comments(&run, &ids.sand).contains(&"Answer".to_owned()), "{age}");
        run.sim.outside().delete_task(&ids.sand).unwrap();
        run.pass(300);
        run.sim.outside().restore_task(&ids.sand).unwrap();
        run.pass(120);
        run.open(&ids.sand);
        run.pass(120);
        let have = comments(&run, &ids.sand);
        assert!(have.contains(&"Answer".to_owned()), "{age}: {have:?}");
    }
}

/// The comments of the open task are read while a deletion that still waits hides it.
#[test]
fn cap_undo__unsent_deletion_does_not_cost_replies() {
    let (mut sim, ids) = Sim::small();
    sim.quirks().replies_in_item_comments = false;
    let root = sim.outside().comment(&ids.sand, "Question").unwrap();
    reply(&mut sim, &root, "Answer");
    let mut run = Run::new(sim, Options::new(1));
    run.pass(120);
    run.open(&ids.sand);
    run.pass(60);
    let before = comments(&run, &ids.sand);
    assert!(before.contains(&"Answer".to_owned()), "{before:?}");
    // Nobody can look at the task, so its deletion waits.
    run.disturb = Some(Box::new(|r| {
        let looks = matches!(r, Request::GetTasks { .. } | Request::ListDependencies { .. });
        looks.then_some(BROKEN)
    }));
    let deletion = run.submit(Edit::DeleteTask(run.id(&ids.sand)));
    run.pass(60);
    assert_eq!(count(&run, |r| matches!(r, Request::DeleteTask { .. })), 0);
    assert!(run.undo(deletion.undo));
    run.disturb = None;
    run.pass(300);
    assert_eq!(comments(&run, &ids.sand), before);
}
