//! What the review of the engine found. Every test here says what should be true, and fails.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(clippy::print_stdout, clippy::allow_attributes, reason = "measurements")]

mod common;

use std::time::Duration;

use api::request::{CommentTarget, CommentText, FolderScope, TaskScope};
use api::{Id, Reply, Request};
use common::{Run, count, is_create, new_task};
use jiff::SignedDuration;
use jiff::civil::date;
use model::{Edit, Schedule, SyncPhase};
use sim::{Access, Entity, Fault, Sim};
use sync::{Input, Options};

fn planned(from: i8, to: i8) -> Schedule {
    Schedule::Planned {
        start: date(2026, 3, from).at(9, 0, 0, 0),
        due: date(2026, 3, to).at(17, 0, 0, 0),
        duration: 480,
        work_on_weekends: false,
    }
}

const BROKEN: Fault = Fault::ServerError { code: 500, applied: false };

fn start_of(run: &Run, id: &Id) -> jiff::civil::Date {
    run.sim.world().task(id).unwrap().dates.unwrap().start.unwrap().date()
}

/// The user takes a link away so that the later task stays where it is, then moves the first one.
#[test]
fn order_a_removed_link_no_longer_moves_the_other_task() {
    let (mut run, ids) = Run::small();
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0.id;
    run.offline = true;
    run.submit(Edit::RemoveLink(link));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(5);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(120);
    println!("attention: {:#?}", run.attention());
    let writes: Vec<_> = run
        .sent
        .iter()
        .filter(|s| {
            matches!(s.request, Request::UpdateTask { .. } | Request::DeleteDependency { .. })
        })
        .map(|s| format!("{} {:?}", s.at, s.request))
        .collect();
    println!("{writes:#?}");
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "nobody moved this task");
}

/// The same online, one second apart.
#[test]
fn order_a_removed_link_no_longer_moves_the_other_task_online() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0.id;
    run.submit(Edit::RemoveLink(link));
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(120);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "nobody moved this task");
}

/// Online, with a slow answer about the link.
#[test]
fn order_a_removed_link_no_longer_moves_the_other_task_if_it_is_read_slowly() {
    let (mut run, ids) = Run::small();
    run.pass(120);
    let link = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().links[0].0.id;
    run.disturb = Some(Box::new(|r| {
        matches!(r, Request::GetDependencies { .. }).then_some(Fault::Slow(Duration::from_secs(4)))
    }));
    run.submit(Edit::RemoveLink(link));
    run.pass(2);
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.pass(120);
    assert_eq!(start_of(&run, &ids.paint), date(2026, 3, 4), "nobody moved this task");
}

/// The user moves a task and then says that another one, which already fits, follows it.
#[test]
fn order_a_new_link_does_not_overtake_the_move_before_it() {
    let (mut run, ids) = Run::small();
    let dates = api::request::Dates::span(date(2026, 3, 16), date(2026, 3, 17));
    run.sim.outside().set_dates(&ids.beans, dates).unwrap();
    run.pass(120);
    run.offline = true;
    run.submit(Edit::SetSchedule(run.id(&ids.sand), planned(10, 12)));
    run.submit(Edit::AddLink {
        predecessor: run.id(&ids.sand),
        successor: run.id(&ids.beans),
        kind: model::LinkKind::FinishToStart,
        lag: 0,
    });
    run.pass(5);
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(120);
    assert_eq!(run.attention(), []);
    assert_eq!(start_of(&run, &ids.beans), date(2026, 3, 16), "nobody moved this task");
}

#[test]
fn stuck_reference_data_that_fails_does_not_stop_everything() {
    let (sim, ids) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    run.crash();
    run.disturb = Some(Box::new(|r| matches!(r, Request::ListColors).then_some(BROKEN)));
    run.crash();
    run.pass(6 * 3600);
    println!("{:?} {} requests", run.status, run.sent.len());
    assert!(run.view().task_by_remote(&ids.sand).unwrap().is_some(), "no task after six hours");
}

#[test]
fn stuck_one_task_that_wrike_cannot_show_does_not_hold_back_other_edits() {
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
    println!("seconds until each edit arrived: {waits:?}");
    assert!(waits.iter().all(|wait| *wait < 30), "{waits:?}");
}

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
fn incomplete_replies_are_loaded_although_the_user_looked_away() {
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
            // `pass_until` may have waited too long, so make sure.
        }
        if looks_away {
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
fn lost_replies_stay_when_two_lists_of_comments_overlap() {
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
            if lost.is_empty() {
                for sent in &run.sent[run.sent.len().saturating_sub(25)..] {
                    println!("{} {:.150?}", sent.at, sent.request);
                }
            }
            lost.push(round);
        }
    }
    run.step(Input::SyncNow);
    run.open(&ids.beans);
    run.pass(600);
    let have = comments(&run, &ids.beans);
    assert!(have.contains(&"Answer".to_owned()), "lost since {:?}: {have:?}", lost.first());
}

/// One comment that cannot be read stops the comments of all tasks.
#[test]
fn stuck_one_comment_does_not_stop_the_comments_of_other_tasks() {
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

/// A folder that was not shared before holds old tasks.
#[test]
fn incomplete_descriptions_of_tasks_that_were_shared_later() {
    let (mut sim, ids) = Sim::small();
    sim.outside().set_access(&ids.dinghy, Some(Access::None)).unwrap();
    let mut run = Run::new(sim, Options::new(1));
    run.pass(300);
    assert!(run.task(&ids.sand).is_none());
    run.sim.outside().set_access(&ids.dinghy, None).unwrap();
    run.pass(48 * 3600);
    assert!(run.task(&ids.sand).is_some());
    let have = run.view().detail(run.id(&ids.sand)).unwrap().unwrap().description;
    let there = run.sim.world().task(&ids.sand).unwrap().description.unwrap();
    assert_eq!(have, there);
}

#[test]
fn clock_spaces_are_compared_although_the_clock_was_ahead() {
    let (sim, ids) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    run.set_clock(SignedDuration::from_hours(48));
    run.crash();
    run.pass(2 * 3600);
    run.set_clock(SignedDuration::ZERO);
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    run.pass(24 * 3600);
    assert_eq!(run.differences(), Vec::<String>::new());
}

#[test]
fn clock_an_erased_task_goes_although_the_clock_was_ahead() {
    let (mut run, ids) = Run::small();
    run.set_clock(SignedDuration::from_hours(48));
    run.view_folder(&ids.garden);
    run.sim.outside().erase_task(&ids.beans).unwrap();
    run.pass(120);
    run.set_clock(SignedDuration::ZERO);
    run.pass(24 * 3600);
    assert!(run.task(&ids.beans).is_none(), "still here a day later");
}

#[test]
fn clock_an_edit_leaves_although_the_clock_was_ahead_before_the_restart() {
    let (mut run, ids) = Run::small();
    run.set_clock(SignedDuration::from_hours(48));
    for _ in 0..6 {
        run.sim.faults().next_write(Fault::RequestLost);
    }
    run.submit(Edit::SetTitle(run.id(&ids.sand), "Mine".into()));
    run.pass_until(1200, |run| run.edits()[0].next_at.is_some());
    run.clock_ahead = SignedDuration::ZERO;
    run.crash();
    run.pass(24 * 3600);
    println!("{:?}", run.status());
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Mine");
}

#[test]
fn clock_a_create_is_not_repeated_because_the_clock_jumped() {
    let (mut run, ids) = Run::small();
    run.sim.faults().next_write(Fault::AppliedLate(Duration::from_secs(50)));
    run.submit(new_task(&run, "Buy varnish", &ids.dinghy));
    run.pass_until(60, |run| run.edits()[0].state == store::IntentState::Uncertain);
    run.set_clock(SignedDuration::from_mins(5));
    run.pass(600);
    println!("{} creates", count(&run, is_create));
    assert_eq!(run.sim.log().created(Entity::Task).len(), 1);
}

/// A status that was made shortly after the reference data was read.
#[test]
fn incomplete_a_new_status_is_known_soon() {
    let (sim, ids) = Sim::small();
    let mut run = Run::new(sim, Options::new(1));
    let start = run.sim.now();
    let doing = ids.doing.clone();
    let hidden = std::rc::Rc::new(std::cell::Cell::new(true));
    let is_hidden = hidden.clone();
    run.rewrite = Some(Box::new(move |_, reply| match reply {
        Reply::Workflows(mut flows) if is_hidden.get() => {
            for flow in &mut flows {
                if let Some(all) = &mut flow.custom_statuses {
                    all.retain(|status| status.id != doing);
                }
            }
            Reply::Workflows(flows)
        }
        reply => reply,
    }));
    run.crash();
    run.pass(5 * 60);
    hidden.set(false);
    run.sim.outside().set_status(&ids.sand, &ids.doing).unwrap();
    run.pass(5 * 3600);
    let task = run.task(&ids.sand).unwrap();
    let name = run.view().catalog().unwrap().statuses[&task.status].name.clone();
    println!("{start} status is called {name:?}");
    assert_eq!(name, "Doing");
}

/// The list of all folders left before a folder was renamed and arrives after the change.
#[test]
fn stale_an_old_list_of_folders_does_not_win() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.dinghy);
    run.pass(31 * 60);
    let slow = std::rc::Rc::new(std::cell::Cell::new(false));
    let is_slow = slow.clone();
    run.disturb = Some(Box::new(move |r| match r {
        Request::ListFolders { scope: FolderScope::Account, query }
            if is_slow.get()
                && query
                    .updated_date
                    .as_ref()
                    .is_some_and(|d| d.start.unwrap().as_second() == 946_684_800) =>
        {
            Some(Fault::Slow(Duration::from_secs(25)))
        }
        _ => None,
    }));
    slow.set(true);
    let lists = |run: &Run| {
        run.sent
            .iter()
            .filter(|s| format!("{:?}", s.request).contains("ListFolders"))
            .filter(|s| format!("{:?}", s.request).contains("2000-01-01"))
            .count()
    };
    let before = lists(&run);
    run.pass_until(3600, |run| lists(run) > before);
    run.sim.outside().rename_folder(&ids.ideas, "Good ideas").unwrap();
    let new = run.sim.outside().create_folder(&ids.boatyard, "Sails").unwrap();
    run.step(Input::SyncNow);
    run.pass(60);
    slow.set(false);
    run.pass(20 * 60);
    let view = run.view();
    let catalog = view.catalog().unwrap();
    let name = |id: &Id| {
        let id = view.folder_by_remote(id).unwrap();
        id.and_then(|id| catalog.folders.get(&id)).map(|f| f.title.clone())
    };
    let names = (name(&ids.ideas), name(&new));
    assert_eq!(names, (Some("Good ideas".into()), Some("Sails".into())), "20 minutes later");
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
    println!("{:?}, shown: {}", run.status(), run.task(&ids.launch).is_some());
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
    let early = run.status().last_success;
    println!("{early:?} {:?} shown {}", run.status().phase, run.task(&ids.sand).is_some());
    run.step(Input::SyncNow);
    run.pass(5);
    let status = run.status().clone();
    assert!(run.task(&ids.sand).is_some() || status.last_success.unwrap() < start, "{status:?}");
}

/// Wrike says 200 but keeps the old value.
#[test]
fn done_an_edit_that_wrike_did_not_take_is_reported() {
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
    println!("shown: {:?}", run.task(&ids.sand).unwrap().title);
    let is_noticed = run.pending() > 0 || !run.attention().is_empty();
    assert!(is_noticed, "the edit counts as done: {:?}", run.edits()[0].state);
}

/// How many requests and how much time it takes until tasks are gone that are no longer shared.
#[test]
fn measure_a_folder_that_is_no_longer_shared() {
    let mut sim = Sim::generated(3, 1500);
    let mut folders = sim.world().folders();
    folders.retain(|f| f.scope == Some(api::wire::ItemScope::WsFolder));
    let tasks = sim.world().tasks();
    let inside = |id: &Id| {
        tasks.iter().filter(|t| t.parent_ids.as_ref().is_some_and(|p| p.contains(id))).count()
    };
    let folder = folders.iter().max_by_key(|f| inside(&f.id)).unwrap().id.clone();
    let number = inside(&folder);
    sim.quirks().rate_limit = None;
    let mut run = Run::new(sim, Options::new(1));
    run.pass(600);
    assert_eq!(run.status().phase, SyncPhase::Idle);
    run.sim.outside().set_access(&folder, Some(Access::None)).unwrap();
    run.sent.clear();
    run.pass(3600);
    let single = count(&run, |r| matches!(r, Request::GetTasks { .. }));
    println!(
        "{number} tasks directly in the folder, {single} reads by id in an hour, {} in all",
        run.sent.len()
    );
}
