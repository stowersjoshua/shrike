//! What the time of the last success promises: everything that happened in Wrike before it is here.
//! Notifications rely on that, and so does the user who reads it.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::time::Duration;

use api::request::{CommentTarget, CommentText, TaskChange, TaskScope};
use api::{Id, Request};
use common::Run;
use jiff::{SignedDuration, Timestamp};
use model::{News, NewsKind, SyncPhase};
use sim::{Fault, Sim, SmallWorld};
use sync::{Activity, Input, Options};

const BROKEN: Fault = Fault::ServerError { code: 500, applied: false };

fn last(run: &Run) -> Option<Timestamp> {
    run.status().last_success
}

/// Kim writes to the user.
fn mention(sim: &mut Sim, ids: &SmallWorld, task: &Id, text: &str) {
    let me = ids.me.as_str();
    let text = format!(r#"<a class="stream-user-id avatar" rel="{me}">@Robin Vale</a> {text}"#);
    let comment = CommentText { text, plain_text: None };
    let on = CommentTarget::Task(task.clone());
    sim.outside().request(&Request::CreateComment { on, comment }).unwrap();
}

fn news(run: &mut Run) -> Vec<String> {
    let text = |news: News| match news.what {
        NewsKind::Mentioned { text, .. } => text,
        NewsKind::Assigned => format!("assigned: {}", news.task_title),
    };
    run.store().take_news().unwrap().into_iter().map(text).collect()
}

/// Whatever was there when the application started is not news, also if it is a second old and
/// the lists that hold it come late.
#[test]
fn what_was_written_just_before_the_first_sync_is_not_news() {
    for slow in ["none", "comments", "last week", "folders", "bin"] {
        let (mut sim, ids) = Sim::small();
        sim.advance(Duration::from_secs(3600));
        mention(&mut sim, &ids, &ids.sand, "old");
        sim.outside().request(&assign(&ids.beans, &ids.me)).unwrap();
        sim.advance(Duration::from_secs(1));
        let mut run = Run::new(sim, Options::new(1));
        run.disturb = Some(Box::new(move |request| {
            let is_slow = match (slow, request) {
                ("comments", Request::ListRecentComments(query)) => query.created_date.is_some(),
                ("last week", Request::ListRecentComments(query)) => query.created_date.is_none(),
                ("folders", Request::ListFolders { .. }) => true,
                ("bin", Request::ListTasks { scope, .. }) => {
                    matches!(scope, TaskScope::Folder { .. })
                }
                _ => false,
            };
            is_slow.then_some(Fault::Slow(Duration::from_secs(25)))
        }));
        run.pass_until(300, |run| last(run).is_some());
        run.pass(300);
        assert_eq!(news(&mut run), Vec::<String>::new(), "slow: {slow}");

        mention(&mut run.sim, &ids, &ids.sand, "new");
        run.pass(240);
        assert_eq!(news(&mut run), ["@Robin Vale new"], "slow: {slow}");
    }
}

fn assign(task: &Id, who: &Id) -> Request {
    let change = TaskChange { add_responsibles: vec![who.clone()], ..Default::default() };
    Request::UpdateTask { id: task.clone(), change }
}

#[test]
fn the_first_success_waits_for_the_comments() {
    let (sim, _) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    run.disturb = Some(Box::new(|request| {
        matches!(request, Request::ListRecentComments(_)).then_some(BROKEN)
    }));
    run.pass(600);
    assert_eq!(last(&run), None);
    assert!(matches!(run.status().phase, SyncPhase::Failed { .. }), "{:?}", run.status());
    run.disturb = None;
    run.pass(330);
    assert!(last(&run).is_some());
    assert_eq!(run.status().phase, SyncPhase::Idle);
}

/// At every moment of a long day, with work going on in Wrike.
#[test]
fn success_goes_on_in_every_normal_case() {
    type Case = (&'static str, fn(&mut Run, &SmallWorld));
    let cases: [Case; 6] = [
        ("nothing happens", |_, _| {}),
        ("one task cannot be read", |run, ids| {
            let bad = ids.beans.clone();
            run.disturb = Some(Box::new(move |request| match request {
                Request::GetTasks { ids, .. } if ids.contains(&bad) => Some(BROKEN),
                _ => None,
            }));
            // Reported as changed, so that somebody wants to read it by id.
            run.sim.outside().delete_task(&ids.beans).unwrap();
            run.sim.outside().restore_task(&ids.beans).unwrap();
        }),
        ("a task is hidden", |run, ids| {
            run.sim.outside().erase_task(&ids.beans).unwrap();
        }),
        ("the colors cannot be read", |run, _| {
            let colors = |request: &Request| matches!(request, Request::ListColors);
            run.disturb = Some(Box::new(move |request| colors(request).then_some(BROKEN)));
            run.crash();
        }),
        ("a folder is new", |run, ids| {
            run.sim.outside().create_folder(&ids.boatyard, "Sails").unwrap();
        }),
        ("the computer was off", |run, _| run.crash()),
    ];
    for (name, start) in cases {
        let (mut run, ids) = Run::small();
        start(&mut run, &ids);
        run.pass(180);
        for (activity, longest) in [(Activity::Active, 300), (Activity::Idle, 21 * 60)] {
            run.step(Input::Activity(activity));
            run.pass(longest);
            for round in 0..40 {
                if round % 3 == 0 {
                    let title = format!("Sand it {round}");
                    run.sim.outside().set_title(&ids.sand, &title).unwrap();
                }
                run.pass(97);
                let age = run.now().duration_since(last(&run).unwrap()).as_secs();
                assert!(age < longest, "{name}: {age} s ago when {activity:?}");
                assert_eq!(run.status().phase, SyncPhase::Idle, "{name}");
            }
        }
    }
}

/// Whatever happened before the last success is here.
#[test]
fn success_means_that_everything_before_it_is_here() {
    let (mut run, ids) = Run::small();
    run.disturb = Some(Box::new(|request| match request {
        Request::ListTasks { .. } | Request::ListFolders { .. } => {
            Some(Fault::Slow(Duration::from_secs(9)))
        }
        _ => None,
    }));
    for round in 0..60 {
        let at = run.now();
        let title = format!("Round {round}");
        let mut outside = run.sim.outside();
        outside.set_title(&ids.sand, &title).unwrap();
        outside.rename_folder(&ids.ideas, &title).unwrap();
        let new = outside.create_task(&ids.dinghy, &title).unwrap();
        if round % 2 == 0 {
            outside.delete_task(&ids.launch).unwrap();
        } else {
            outside.restore_task(&ids.launch).unwrap();
        }
        let said = outside.comment(&new, &title).unwrap();
        run.pass_until(1200, |run| last(run).unwrap() > at);
        assert_eq!(run.task(&ids.sand).unwrap().title, title);
        assert_eq!(run.task(&ids.launch).is_some(), round % 2 == 1, "{title}");
        let view = run.view();
        let folder = view.folder_by_remote(&ids.ideas).unwrap().unwrap();
        assert_eq!(view.catalog().unwrap().folders[&folder].title, title);
        let detail = view.detail(run.id(&new)).unwrap().unwrap();
        assert_eq!(detail.comments.len(), 1, "{said:?} in {title}");
        run.pass(i64::from(round));
    }
}

/// The clock goes back by a day. The last success goes with it instead of standing still.
#[test]
fn success_goes_on_although_the_clock_was_set_back() {
    let (mut run, _) = Run::small();
    run.set_clock(SignedDuration::from_hours(24));
    run.pass(300);
    run.set_clock(SignedDuration::ZERO);
    assert!(last(&run).unwrap() <= run.now());
    run.pass(300);
    assert!(run.now().duration_since(last(&run).unwrap()).as_secs() < 300);
}

#[test]
fn success_is_not_reported_while_deletions_cannot_be_read() {
    let (mut run, ids) = Run::small();
    run.disturb = Some(Box::new(|r| match r {
        Request::ListTasks { scope: TaskScope::Folder { .. }, .. } => Some(BROKEN),
        _ => None,
    }));
    let start = run.now();
    run.sim.outside().delete_task(&ids.launch).unwrap();
    run.pass(3600);
    let is_right = run.task(&ids.launch).is_none();
    let status = run.status().clone();
    assert!(
        is_right || status.last_success.unwrap() < start || status.phase != SyncPhase::Idle,
        "a deleted task is shown, and the status says all is well"
    );
}

/// The first load is over, but a space that is taken back is still empty.
#[test]
fn success_is_not_reported_before_a_space_is_loaded_again() {
    let (mut run, ids) = Run::small();
    let folder = |run: &Run, id: &Id| run.view().folder_by_remote(id).unwrap().unwrap();
    let (boatyard, garden) = (folder(&run, &ids.boatyard), folder(&run, &ids.garden));
    run.step(Input::SetSynced(vec![garden]));
    run.pass(600);
    run.disturb = Some(Box::new(|r| match r {
        Request::ListTasks { scope: TaskScope::Folder { .. }, .. } => {
            Some(Fault::Slow(Duration::from_secs(30)))
        }
        _ => None,
    }));
    let start = run.now();
    run.step(Input::SetSynced(vec![boatyard, garden]));
    run.pass(20);
    run.step(Input::SyncNow);
    run.pass(5);
    let status = run.status().clone();
    assert!(run.task(&ids.sand).is_some() || status.last_success.unwrap() < start, "{status:?}");
}
