//! New tasks and comments: Wrike gets each of them once, whatever happens on the way.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::time::Duration;

use api::{Id, Request};
use common::{Run, count, is_create, new_task};
use model::{Edit, Problem, Resolution, Side};
use sim::{Access, Entity, Fault};
use sync::{Activity, Input};

fn is_comment(request: &Request) -> bool {
    matches!(request, Request::CreateComment { .. })
}

fn comments_with(run: &Run, text: &str) -> usize {
    let comments = run.sim.world().comments();
    comments.iter().filter(|comment| comment.text.as_deref() == Some(text)).count()
}

/// The rank of a task and how many were made with its title.
fn made(run: &Run, title: &str) -> (String, usize) {
    let mut tasks = run.sim.world().tasks();
    tasks.retain(|task| task.title.as_deref() == Some(title));
    (tasks[0].priority.clone().unwrap(), tasks.len())
}

#[test]
fn a_new_task_gets_the_place_that_the_user_chose() {
    for side in [Side::Above, Side::Below] {
        let (mut run, ids) = Run::small();
        let Edit::CreateTask(mut new) = new_task(&run, "Sew a sail", &ids.dinghy) else {
            unreachable!()
        };
        new.place = Some((run.id(&ids.paint), side));
        run.submit(Edit::CreateTask(new));
        run.settle();
        run.check();
        let rank = |id: &Id| run.sim.world().task(id).unwrap().priority.unwrap();
        let (rank, own) =
            ([&ids.launch, &ids.paint, &ids.sand].map(rank), made(&run, "Sew a sail"));
        // Launch, paint, sand, from the top. The order is descending.
        let is_between = match side {
            Side::Above => rank[0] > own.0 && own.0 > rank[1],
            Side::Below => rank[1] > own.0 && own.0 > rank[2],
        };
        assert!(is_between, "{side:?} {rank:?} {own:?}");
    }
}

#[test]
fn a_new_task_arrives_although_its_neighbor_is_gone() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    let Edit::CreateTask(mut new) = new_task(&run, "Sew a sail", &ids.dinghy) else {
        unreachable!()
    };
    new.place = Some((run.id(&ids.paint), Side::Above));
    run.submit(Edit::CreateTask(new));
    run.pass(5);
    run.sim.outside().erase_task(&ids.paint).unwrap();
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(20);
    assert_eq!(count(&run, is_create), 3, "one without network, one refused and one without place");
    assert_eq!(made(&run, "Sew a sail").1, 1);
    assert_eq!(run.attention(), []);
    run.settle();
    run.check();
}

/// Without the place, Wrike says what is really wrong.
#[test]
fn a_new_task_that_is_refused_for_another_reason_is_reported() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    let Edit::CreateTask(mut new) = new_task(&run, "Sew a sail", &ids.ideas) else {
        unreachable!()
    };
    new.place = Some((run.id(&ids.paint), Side::Above));
    run.submit(Edit::CreateTask(new));
    run.sim.outside().set_access(&ids.ideas, Some(Access::Read)).unwrap();
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(20);
    let [item] = run.attention().try_into().unwrap();
    assert!(matches!(item.problem, Problem::Rejected { .. }));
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
