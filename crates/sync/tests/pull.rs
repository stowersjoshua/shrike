//! Following what happens in Wrike.

#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::time::Duration;

use api::request::{Dates, TaskScope};
use api::{Id, Reply, Request};
use common::{Run, Sent};
use jiff::Timestamp;
use jiff::civil::date;
use model::{Edit, Scope, SyncPhase};
use sim::{Access, Fault, Rates, Sim, SmallWorld};
use sync::{Activity, Input, Options, Priority};

/// The hand-written world before anything is loaded.
fn empty(options: Options) -> (Run, SmallWorld) {
    let (sim, ids) = Sim::small();
    (Run::new(sim, options), ids)
}

fn small_pages(size: u32) -> Options {
    Options { page_size: size, text_page_size: size, ..Options::new(1) }
}

fn title(run: &Run, id: &Id) -> Option<String> {
    run.task(id).map(|task| task.title)
}

fn is_list(sent: &Sent) -> bool {
    matches!(sent.request, Request::ListTasks { .. })
}

/// Lists of the whole account that ask for everything.
fn full_lists(run: &Run) -> usize {
    let is_full = |sent: &&Sent| match &sent.request {
        Request::ListTasks { scope: TaskScope::Account, query } => {
            query.updated_date.as_ref().is_none_or(|range| range.start.is_none())
        }
        _ => false,
    };
    run.sent.iter().filter(is_full).count()
}

fn after(run: &Run, at: Timestamp) -> impl Iterator<Item = &Sent> {
    run.sent.iter().filter(move |sent| sent.at >= at)
}

// The first load

#[test]
fn everything_is_loaded_at_the_start() {
    let (mut run, ids) = Run::small();
    assert_eq!(title(&run, &ids.sand).unwrap(), "Sand the hull");
    assert!(run.task(&ids.old_plan).is_none());
    run.check();
}

#[test]
fn the_first_load_shows_how_far_it_is() {
    let (mut run, _) = empty(small_pages(2));
    let mut seen = Vec::new();
    for _ in 0..600 {
        if let SyncPhase::Syncing { done, .. } = run.status().phase {
            seen.push(done);
        }
        run.pass(1);
    }
    assert!(seen.is_sorted() && seen.last() > Some(&2), "{seen:?}");
    assert_eq!(run.status().phase, SyncPhase::Idle);
}

#[test]
fn the_first_load_continues_after_a_crash() {
    let (mut whole, _) = empty(small_pages(1));
    whole.pass(40);
    whole.check();
    let requests = whole.sent.len();
    for stop in (1..requests).step_by(4) {
        let (mut run, _) = empty(small_pages(1));
        while run.sent.len() < stop {
            run.pass(1);
        }
        run.crash();
        run.pass(40);
        run.check();
        let extra = run.sent.len() - requests;
        assert!(extra < 20, "{extra} of {requests} requests again after a crash at {stop}");
    }
}

#[test]
fn what_is_on_the_screen_is_loaded_first() {
    let sim = Sim::generated(5, 400);
    let mut run = Run::new(sim, small_pages(10));
    run.pass_until(60, |run| matches!(run.status().phase, SyncPhase::Syncing { done: 1.., .. }));
    let folder = {
        // The one whose tasks changed the longest time ago would come last.
        let world = run.sim.world();
        let mut tasks = world.tasks();
        tasks.sort_by_key(|task| task.updated_date);
        let known = |id: &Id| run.view().folder_by_remote(id).unwrap().is_some();
        let mut homes = tasks.into_iter().flat_map(|task| task.parent_ids.unwrap_or_default());
        homes.find(known).unwrap()
    };
    run.view_folder(&folder);
    let inside = |run: &Run| -> Vec<Id> {
        let world = run.sim.world();
        let is_inside = |task: &api::wire::Task| {
            task.scope == Some(api::wire::ItemScope::WsTask)
                && task.parent_ids.as_ref().is_some_and(|ids| ids.contains(&folder))
        };
        world.tasks().into_iter().filter(is_inside).map(|task| task.id).collect()
    };
    let wanted = inside(&run);
    run.pass_until(20, |run| wanted.iter().all(|id| run.task(id).is_some()));
    assert!(matches!(run.status().phase, SyncPhase::Syncing { .. }), "the rest is still loading");
}

/// Lists show the old state for a while, also after we were told that the folder is gone.
#[test]
fn a_folder_deleted_during_the_first_load_takes_its_tasks_along() {
    for seconds in 0..12 {
        let (mut run, ids) = empty(small_pages(1));
        run.sim.quirks().list_delay = Duration::from_secs(10);
        run.sim.quirks().delete_bumps_descendants = false;
        run.pass(seconds);
        run.sim.outside().delete_folder(&ids.dinghy).unwrap();
        run.step(Input::SyncNow);
        run.pass(120);
        run.settle();
        run.check();
    }
}

#[test]
fn a_space_can_be_left_out_and_taken_back() {
    let (mut run, ids) = Run::small();
    let boatyard = run.view().folder_by_remote(&ids.boatyard).unwrap().unwrap();
    let garden = run.view().folder_by_remote(&ids.garden).unwrap().unwrap();
    run.step(Input::SetSynced(vec![boatyard]));
    assert!(run.task(&ids.beans).is_none());
    run.sim.outside().set_title(&ids.beans, "Plant peas").unwrap();
    run.pass(600);
    assert!(run.task(&ids.beans).is_none());
    assert!(run.task(&ids.sand).is_some());

    run.step(Input::SetSynced(vec![boatyard, garden]));
    run.pass(120);
    assert_eq!(title(&run, &ids.beans).unwrap(), "Plant peas");
    run.check();
}

// Changes

#[test]
fn cap_sync__delta_shows_a_change_at_the_next_check() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.dinghy);
    run.pass(60);
    run.sent.clear();
    run.sim.outside().set_title(&ids.sand, "Sand and oil the hull").unwrap();
    run.sim.outside().comment(&ids.sand, "Oil is in the shed").unwrap();
    let new = run.sim.outside().create_task(&ids.dinghy, "Sew a sail").unwrap();
    run.pass(30);
    assert_eq!(title(&run, &ids.sand).unwrap(), "Sand and oil the hull");
    assert_eq!(title(&run, &new).unwrap(), "Sew a sail");
    run.pass(30);
    assert_eq!(full_lists(&run), 0);
    run.check();
}

/// Lists can be late, and the clock of the computer can be wrong.
#[test]
fn cap_sync__delta_misses_nothing_that_wrike_shows_late() {
    for minutes in [0, 200, -200] {
        let (mut run, ids) = Run::small();
        run.clock_ahead = jiff::SignedDuration::from_mins(minutes);
        run.step(Input::Tick);
        run.sim.quirks().list_delay = Duration::from_secs(9);
        for round in 0..12 {
            let task = [&ids.sand, &ids.beans, &ids.launch][round % 3];
            run.sim.outside().set_title(task, &format!("Round {round}")).unwrap();
            run.pass(7);
        }
        run.pass(120);
        assert_eq!(title(&run, &ids.launch).unwrap(), "Round 11", "{minutes}");
        run.check();
    }
}

/// Wrike does not count a new link as a change of the tasks.
#[test]
fn cap_sync__delta_finds_links_by_comparing() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.dinghy);
    run.sim.outside().unlink(&ids.sand_then_paint).unwrap();
    run.pass(180);
    run.check();
    run.sim.outside().link(&ids.sand, &ids.paint).unwrap();
    run.pass(180);
    run.check();
}

#[test]
fn the_open_task_is_read_again_by_itself() {
    let (mut run, ids) = Run::small();
    run.open(&ids.sand);
    run.pass(10);
    let detail = run.view().detail(run.id(&ids.sand)).unwrap().unwrap();
    assert!(detail.complete);
    assert_eq!((detail.comments.len(), detail.attachments.len()), (2, 1));
    run.sim.outside().comment(&ids.sand, "Use the fine paper").unwrap();
    run.pass(45);
    let detail = run.view().detail(run.id(&ids.sand)).unwrap().unwrap();
    assert_eq!(detail.comments.last().unwrap().markup, "Use the fine paper");
}

// Deletions

#[test]
fn cap_sync__deletes_hide_a_deleted_task_soon_and_bring_it_back() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.dinghy);
    run.sim.outside().delete_task(&ids.launch).unwrap();
    run.pass(60);
    assert!(run.task(&ids.launch).is_none());
    run.sim.outside().restore_task(&ids.launch).unwrap();
    run.pass(60);
    assert!(run.task(&ids.launch).is_some());
    run.settle();
    run.check();
}

#[test]
fn cap_sync__deletes_follow_moved_tasks_and_deleted_folders() {
    let (mut run, ids) = Run::small();
    run.sim.outside().move_task(&ids.sand, &ids.garden).unwrap();
    run.sim.outside().delete_folder(&ids.ideas).unwrap();
    run.settle();
    let garden = run.view().folder_by_remote(&ids.garden).unwrap().unwrap();
    assert_eq!(run.task(&ids.sand).unwrap().folders, [garden]);
    run.check();
}

/// What cannot be found may only be late, so a task goes after a second look.
#[test]
fn cap_sync__deletes_remove_an_erased_task_after_a_second_look() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.garden);
    run.sim.outside().erase_task(&ids.beans).unwrap();
    run.pass(5 * 60);
    assert!(run.task(&ids.beans).is_some(), "too early to be sure");
    run.pass(20 * 60);
    assert!(run.task(&ids.beans).is_none());
    run.check();
}

#[test]
fn cap_sync__deletes_never_follow_from_failed_requests() {
    let (mut run, _) = Run::small();
    let count = |run: &Run| {
        let view = run.view();
        let spaces = view.catalog().unwrap().spaces.clone();
        let tasks = |space: &model::FolderId| view.tasks(Scope::Folder(*space)).unwrap().tasks;
        spaces.iter().map(|space| tasks(space).len()).sum::<usize>()
    };
    let before = count(&run);
    assert!(before > 0);
    let faults = [
        Rates { server_error: 1.0, ..Rates::default() },
        Rates { html_page: 1.0, ..Rates::default() },
        Rates { request_lost: 1.0, ..Rates::default() },
        Rates { not_sent: 1.0, ..Rates::default() },
        Rates { too_many_requests: 1.0, ..Rates::default() },
        Rates::evenly(0.9),
    ];
    for rates in faults {
        run.sim.faults().rates(rates);
        for _ in 0..12 {
            run.step(Input::SyncNow);
            run.pass(10 * 60);
            assert_eq!(count(&run), before, "{rates:?}");
        }
    }
    run.settle();
    run.check();
}

#[test]
fn a_space_that_may_not_be_read_does_not_stop_the_others() {
    let (mut run, ids) = Run::small();
    run.sim.outside().set_access(&ids.garden, Some(Access::None)).unwrap();
    run.view_folder(&ids.garden);
    run.pass(300);
    run.sim.outside().set_title(&ids.sand, "Sand it twice").unwrap();
    run.pass(120);
    assert_eq!(title(&run, &ids.sand).unwrap(), "Sand it twice");
    assert_eq!(run.status().phase, SyncPhase::Idle);
    run.sim.outside().set_access(&ids.garden, None).unwrap();
    run.settle();
    run.check();
}

/// Wrike refuses a whole batch because of one id that it does not know.
#[test]
fn one_unknown_id_does_not_spoil_the_batch() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    run.pass(60);
    run.sim.outside().erase_task(&ids.beans).unwrap();
    for id in [&ids.sand, &ids.paint, &ids.launch, &ids.beans] {
        let task = run.id(id);
        run.submit(Edit::SetTitle(task, format!("New name for {}", id.as_str())));
    }
    run.offline = false;
    run.step(Input::Network(true));
    run.pass(90);
    for id in [&ids.sand, &ids.paint, &ids.launch] {
        let there = run.sim.world().task(id).unwrap().title.unwrap();
        assert_eq!(there, format!("New name for {}", id.as_str()));
    }
}

/// For an id that Wrike cannot decode, it refuses the whole batch with 400 and "Invalid Task ID".
#[test]
fn an_id_that_wrike_cannot_decode_blocks_no_other_task_or_link() {
    let (mut run, ids) = Run::small();
    let dates = |day| Dates::span(date(2026, 3, day), date(2026, 3, day + 1));
    run.sim.outside().set_dates(&ids.beans, dates(16)).unwrap();
    run.sim.outside().set_dates(&ids.oar_rack, dates(18)).unwrap();
    run.pass(300);
    // From now on, the list of changes begins after those two.
    run.sim.outside().set_title(&ids.paint, "Paint it blue").unwrap();
    run.pass(300);
    let (bad_task, bad_link) = (Id::from("no-task"), Id::from("no-link"));
    let (task, link) = (bad_task.clone(), bad_link.clone());
    run.rewrite = Some(Box::new(move |request, reply| match (request, reply) {
        (Request::ListTasks { scope: TaskScope::Folder { .. }, .. }, Reply::Tasks(mut page)) => {
            if let Some(first) = page.items.first_mut() {
                first.dependency_ids.get_or_insert_default().push(link.clone());
                page.items.push(api::wire::Task { id: task.clone(), ..Default::default() });
            }
            Reply::Tasks(page)
        }
        (_, reply) => reply,
    }));
    // Only the comparison of all ids shows these, so they are asked for together with the bad ones.
    run.sim.outside().erase_task(&ids.launch).unwrap();
    run.sim.outside().erase_task(&ids.sand).unwrap();
    let new = run.sim.outside().link(&ids.beans, &ids.oar_rack).unwrap();
    run.sent.clear();
    run.pass(3600 + 1200);
    let asked = |id: &Id| -> Vec<usize> {
        let batch = |sent: &Sent| match &sent.request {
            Request::GetTasks { ids, .. } | Request::GetDependencies { ids } => {
                ids.contains(id).then_some(ids.len())
            }
            _ => None,
        };
        run.sent.iter().filter_map(batch).collect()
    };
    for bad in [&bad_task, &bad_link] {
        let asked = asked(bad);
        assert!(
            asked[0] > 1 && asked.contains(&1),
            "{bad:?} was asked for in batches of {asked:?}"
        );
        assert!(asked.len() < 12, "again and again: {asked:?}");
    }
    assert!(run.task(&ids.launch).is_none() && run.task(&ids.sand).is_none());
    let links = run.view().detail(run.id(&ids.beans)).unwrap().unwrap().links;
    let known = run.view().remote_id(store::Entity::Link(links[0].0.id)).unwrap();
    assert_eq!(known, Some(new));
    assert_eq!(run.status().phase, SyncPhase::Idle);
    let last = run.status().last_success.unwrap();
    assert!(run.now().duration_since(last) < jiff::SignedDuration::from_mins(3));
}

/// The same for comments that the list of a task no longer names.
#[test]
fn an_id_that_wrike_cannot_decode_blocks_no_other_comment() {
    let (mut run, ids) = Run::small();
    let bad = Id::from("no-comment");
    let (id, on) = (bad.clone(), ids.sand.clone());
    run.rewrite = Some(Box::new(move |request, reply| match (request, reply) {
        (Request::ListComments { .. }, Reply::Comments(mut comments)) => {
            if let Some(mut strange) = comments.first().cloned() {
                assert_eq!(strange.task_id.as_ref(), Some(&on));
                strange.id = id.clone();
                comments.push(strange);
            }
            Reply::Comments(comments)
        }
        (_, reply) => reply,
    }));
    run.open(&ids.sand);
    run.pass(30);
    let count = |run: &Run| run.view().detail(run.id(&ids.sand)).unwrap().unwrap().comments.len();
    assert_eq!(count(&run), 3);
    run.rewrite = Some(Box::new(|request, reply| match request {
        Request::ListComments { .. } => Reply::Comments(vec![]),
        _ => reply,
    }));
    run.sent.clear();
    run.pass(600);
    let is_batch = |sent: &Sent| {
        matches!(&sent.request,
        Request::GetComments { ids, .. } if ids.len() == 3 && ids.contains(&bad))
    };
    assert!(run.sent.iter().any(is_batch));
    assert_eq!(count(&run), 2, "the real ones are still there");
}

// Limits

#[test]
fn cap_sync__throttle_waits_and_sends_edits_first() {
    let (mut run, ids) = Run::small();
    run.view_folder(&ids.dinghy);
    run.pass(60);
    let wait = Some(Duration::from_secs(40));
    run.sim.faults().next(Fault::TooManyRequests { retry_after: wait });
    run.sent.clear();
    run.step(Input::SyncNow);
    run.pass(3);
    assert_eq!(run.status().phase, SyncPhase::Throttled);
    let limited = run.sent.len();
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    run.step(Input::SyncNow);
    run.pass(35);
    assert_eq!(run.sent.len(), limited, "something was sent during the wait");
    run.pass(20);
    assert_eq!(run.sent[limited].priority, Priority::Write);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand it well");
    run.pass(60);
    assert_eq!(run.status().phase, SyncPhase::Idle);
    run.check();
}

#[test]
fn cap_sync__throttle_stays_under_the_limit_in_a_large_account() {
    let sim = Sim::generated(3, 300);
    let mut run = Run::new(sim, small_pages(1));
    run.pass(5 * 60);
    assert!(run.sent.len() > 600, "{}", run.sent.len());
    run.check_budget();
}

/// Even when the user types without a pause.
#[test]
fn the_background_is_never_forgotten() {
    let sim = Sim::generated(3, 60);
    let mut run = Run::new(sim, small_pages(5));
    run.pass_until(120, |run| run.status().phase == SyncPhase::Idle);
    let tasks: Vec<_> = {
        let view = run.view();
        let spaces = view.catalog().unwrap().spaces.clone();
        let tasks = |space: &model::FolderId| view.tasks(Scope::Folder(*space)).unwrap().tasks;
        spaces.iter().flat_map(tasks).map(|task| task.id).collect()
    };
    // The hourly comparison becomes due while the user is typing.
    run.pass(57 * 60);
    let start = run.sim.now();
    for round in 0..7 * 60 / 5 {
        for step in 0..3 {
            let task = tasks[(round * 3 + step) % tasks.len()];
            run.submit(Edit::SetTitle(task, format!("Round {round} {step}")));
        }
        run.pass(5);
    }
    let background = after(&run, start).filter(|sent| sent.priority == Priority::Background);
    assert!(background.count() > 0);
    assert!(after(&run, start).any(|sent| sent.priority != Priority::Background && is_list(sent)));
    run.check_budget();
}

// The network and the user

#[test]
fn cap_sync__offline_is_shown_and_ends_by_itself() {
    let (mut run, ids) = Run::small();
    run.offline = true;
    run.pass(90);
    assert_eq!(run.status().phase, SyncPhase::Offline);
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    assert_eq!((title(&run, &ids.sand).unwrap(), run.status().pending), ("Sand it well".into(), 1));
    run.sent.clear();
    run.pass(60 * 60);
    assert!(run.sent.len() < 30, "{} attempts in an hour", run.sent.len());
    run.sim.outside().set_title(&ids.beans, "Plant peas").unwrap();

    run.offline = false;
    run.pass(6 * 60);
    assert_eq!((&run.status().phase, run.status().pending), (&SyncPhase::Idle, 0));
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand it well");
    assert_eq!(title(&run, &ids.beans).unwrap(), "Plant peas");
    run.check();
}

#[test]
fn a_refused_token_stops_everything_and_loses_nothing() {
    let (mut run, ids) = Run::small();
    run.sim.faults().next(Fault::Unauthorized);
    run.step(Input::SyncNow);
    run.pass(5);
    assert_eq!(run.status().phase, SyncPhase::NeedsSignIn);
    let sand = run.id(&ids.sand);
    run.submit(Edit::SetTitle(sand, "Sand it well".into()));
    run.sent.clear();
    run.pass(60 * 60);
    assert_eq!(run.sent.len(), 0);
    assert!(run.task(&ids.beans).is_some());

    run.step(Input::SignedIn);
    run.pass(60);
    assert_eq!(run.status().phase, SyncPhase::Idle);
    assert_eq!(run.sim.world().task(&ids.sand).unwrap().title.unwrap(), "Sand it well");
    run.check();
}

/// The refusal of the old token can arrive when there is a new one.
#[test]
fn a_late_refusal_does_not_sign_out_again() {
    let (mut run, _) = Run::small();
    run.sim.faults().next(Fault::Unauthorized);
    run.step(Input::SyncNow);
    run.step(Input::SignedIn);
    run.pass(60);
    assert_eq!(run.status().phase, SyncPhase::Idle);
}

#[test]
fn it_is_quiet_when_nobody_looks() {
    let (mut run, ids) = Run::small();
    let mut requests = |input: Input| {
        run.step(input);
        run.pass(10 * 60);
        run.sent.clear();
        run.pass(60 * 60);
        run.sent.len()
    };
    let scope = requests(Input::Activity(Activity::Active));
    let idle = requests(Input::Activity(Activity::Idle));
    let asleep = requests(Input::Activity(Activity::Suspended));
    assert!(idle * 3 < scope && idle > 0, "{idle} and {scope}");
    assert_eq!(asleep, 0);

    run.sim.outside().set_title(&ids.sand, "Sand it twice").unwrap();
    run.step(Input::Activity(Activity::Active));
    run.pass(20);
    assert_eq!(title(&run, &ids.sand).unwrap(), "Sand it twice");
}
