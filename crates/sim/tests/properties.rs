//! Rules that hold whatever happens.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use api::request::{Dates, TaskListField};
use api::wire::{self, DatesType};
use api::{Id, NetError, Reply, Request};
use common::*;
use jiff::Span;
use jiff::civil::date;
use proptest::prelude::*;
use sim::{Entity, Fault, Faults, Quirks, Rates, Rng, Sim, What, World};

/// Everything that must be true of the data on the server at any time.
fn check(world: &World, now: jiff::Timestamp) {
    let tasks: BTreeMap<Id, wire::Task> =
        world.tasks().into_iter().map(|task| (task.id.clone(), task)).collect();
    let folders: BTreeMap<Id, wire::Folder> =
        world.folders().into_iter().map(|folder| (folder.id.clone(), folder)).collect();
    let is_deleted = |scope: &Option<wire::ItemScope>| scope.as_ref().unwrap().is_deleted();

    for folder in folders.values() {
        for parent in folder.parent_ids.iter().flatten() {
            let parent = &folders[parent];
            assert!(parent.child_ids.as_ref().unwrap().contains(&folder.id));
            assert_eq!(is_deleted(&folder.scope), is_deleted(&parent.scope), "{}", folder.id);
        }
        for child in folder.child_ids.iter().flatten() {
            assert!(folders[child].parent_ids.as_ref().unwrap().contains(&folder.id));
        }
    }

    let mut links_at: BTreeMap<Id, BTreeSet<Id>> = BTreeMap::new();
    for link in world.dependencies() {
        for end in [link.predecessor_id, link.successor_id].into_iter().flatten() {
            assert!(!is_deleted(&tasks[&end].scope), "a deleted task has no links");
            links_at.entry(end).or_default().insert(link.id.clone());
        }
    }
    for task in tasks.values() {
        let deleted = is_deleted(&task.scope);
        let (parents, supers) =
            (task.parent_ids.clone().unwrap(), task.super_task_ids.clone().unwrap());
        assert!(!parents.is_empty() || !supers.is_empty(), "{} has no home", task.id);
        for parent in &parents {
            assert_eq!(is_deleted(&folders[parent].scope), deleted, "{}", task.id);
        }
        for above in &supers {
            assert!(tasks[above].sub_task_ids.as_ref().unwrap().contains(&task.id));
            assert_eq!(is_deleted(&tasks[above].scope), deleted, "{}", task.id);
        }
        for sub in task.sub_task_ids.iter().flatten() {
            assert!(tasks[sub].super_task_ids.as_ref().unwrap().contains(&task.id));
        }
        let links: BTreeSet<Id> = task.dependency_ids.clone().unwrap().into_iter().collect();
        assert_eq!(links, links_at.remove(&task.id).unwrap_or_default());

        let updated = task.updated_date.unwrap();
        assert!(updated.subsec_nanosecond() == 0 && updated <= now, "{}", task.id);
        let is_completed = task.status == Some(wire::StatusGroup::Completed);
        assert_eq!(task.completed_date.is_some(), is_completed);
        let dates = task.dates.as_ref().unwrap();
        let has = (dates.start.is_some(), dates.due.is_some());
        match dates.kind.as_ref().unwrap() {
            DatesType::Planned => {
                assert_eq!(has, (true, true));
                assert!(dates.start <= dates.due && dates.duration >= Some(0), "{dates:?}");
            }
            DatesType::Milestone => assert_eq!(has, (false, true)),
            _ => assert_eq!(has, (false, false)),
        }
        let files = world.attachments().into_iter().filter(|file| {
            file.task_id.as_ref() == Some(&task.id) && file.current_attachment_id.is_none()
        });
        assert_eq!(task.attachment_count, Some(files.count() as i64));
    }
    let mut ranks: Vec<_> = tasks.values().map(|task| task.priority.clone()).collect();
    ranks.sort();
    ranks.dedup();
    assert_eq!(ranks.len(), tasks.len(), "two tasks share a place");
}

/// A world with some hours of history, made by both sides.
fn busy(seed: u64, steps: usize, faults: f64) -> Sim {
    let mut sim = Sim::generated(seed, 40).with_quirks(Quirks::random(seed));
    sim.faults().rates(Rates::evenly(faults));
    let mut rng = Rng::new(seed);
    for _ in 0..steps {
        step(&mut sim, &mut rng);
    }
    sim
}

fn step(sim: &mut Sim, rng: &mut Rng) {
    if rng.chance(0.3) {
        // Refusals are part of life.
        let _ = sim.outside().do_something(rng);
    } else {
        let request = random_request(rng, sim);
        let _ = sim.exchange(&request, &mut Memory::default());
    }
    sim.advance(Duration::from_millis(rng.next_u64() % 5000));
}

/// `PROPTEST_CASES=5000` for a long search.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|cases| cases.parse().ok()).unwrap_or(96)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn the_data_stays_consistent(seed: u64, steps in 1usize..80) {
        let sim = busy(seed, steps, 0.2);
        check(sim.world(), sim.now());
    }

    #[test]
    fn a_refused_request_and_a_read_change_nothing(seed: u64) {
        let mut sim = busy(seed, 20, 0.0);
        sim.quirks().bulk_is_atomic = true;
        let mut rng = Rng::new(!seed);
        for _ in 0..30 {
            let before = sim.world().clone();
            let effects = sim.log().effects().len();
            let request = random_request(&mut rng, &sim);
            let is_read = matches!(request, Request::GetTasks { .. } | Request::ListTasks { .. });
            let result = sim.exchange(&request, &mut Memory::default()).result;
            if is_read || result.is_err() {
                prop_assert!(before == *sim.world(), "{request:?} gave {result:?}");
                prop_assert_eq!(effects, sim.log().effects().len());
            }
        }
    }

    #[test]
    fn what_a_client_changes_is_in_the_next_delta(seed: u64) {
        let mut sim = busy(seed, 10, 0.0);
        sim.quirks().list_delay = Duration::ZERO;
        sim.quirks().unchanged_write_bumps = true;
        sim.advance(Duration::from_secs(60));
        let mut rng = Rng::new(!seed);
        for _ in 0..20 {
            sim.advance(Duration::from_secs(5));
            let (since, last) = (sim.now(), sim.requests() + 1);
            let request = random_request(&mut rng, &sim);
            let result = sim.exchange(&request, &mut Memory::default()).result;
            let mut changed: BTreeSet<Id> = sim
                .log()
                .effects_of(last)
                .filter(|effect| effect.what == What::Rescheduled)
                .map(|effect| effect.id.clone())
                .collect();
            if let Ok(Reply::Tasks(page)) = &result && !matches!(request, Request::GetTasks { .. } | Request::ListTasks { .. }) {
                let live = page.items.iter().filter(|task| !task.scope.as_ref().unwrap().is_deleted());
                changed.extend(live.map(|task| task.id.clone()));
            }
            let updated_date = Some(api::InstantRange::since(since));
            let delta = list(api::request::TaskQuery { updated_date, ..all_tasks() });
            let delta: BTreeSet<Id> =
                tasks(sim.handle(&delta).unwrap()).into_iter().map(|task| task.id).collect();
            prop_assert!(changed.is_subset(&delta), "{request:?}: {changed:?} not in {delta:?}");
        }
    }

    #[test]
    fn updated_dates_never_go_back(seed: u64) {
        let mut sim = busy(seed, 5, 0.1);
        let mut rng = Rng::new(!seed);
        let mut known: BTreeMap<Id, jiff::Timestamp> = BTreeMap::new();
        for _ in 0..40 {
            step(&mut sim, &mut rng);
            for task in sim.world().tasks() {
                let updated = task.updated_date.unwrap();
                let before = known.insert(task.id, updated);
                prop_assert!(before.is_none_or(|before| before <= updated));
            }
        }
    }

    /// The same calls give the same answers, errors, faults, log and data.
    #[test]
    fn the_seed_decides_everything(seed: u64, steps in 1usize..60) {
        let (mut one, mut two) = (busy(seed, steps, 0.3), busy(seed, steps, 0.3));
        prop_assert!(one.world() == two.world());
        prop_assert!(one.log() == two.log());
        prop_assert_eq!(one.now(), two.now());
        let request = list(all_tasks());
        prop_assert_eq!(one.handle(&request), two.handle(&request));
    }

    #[test]
    fn faults_do_what_they_say(seed: u64) {
        let mut sim = busy(seed, 5, 0.0);
        sim.quirks().rate_limit = None;
        sim.clear_log();
        let first = sim.requests() + 1;
        for (no, fault) in Faults::script(seed, first..first + 40, 30) {
            sim.faults().at(no, fault);
        }
        let mut rng = Rng::new(!seed);
        for _ in 0..40 {
            let request = random_request(&mut rng, &sim);
            let before = sim.world().clone();
            let answer = sim.exchange(&request, &mut Memory::default());
            let entry = sim.log().entries().last().unwrap().clone();
            let is_same = before == *sim.world();
            match entry.fault {
                Some(Fault::NotSent) => {
                    let is_right = matches!(answer.result, Err(NetError::NotSent { .. }));
                    prop_assert!(is_same && is_right);
                }
                Some(Fault::RequestLost | Fault::AppliedLate(_)) => {
                    let is_right = matches!(answer.result, Err(NetError::Ambiguous { .. }));
                    prop_assert!(is_same && is_right);
                }
                Some(Fault::TooManyRequests { retry_after: wait }) => {
                    let is_right = matches!(
                        answer.result,
                        Err(NetError::Status { code: 429, retry_after, .. }) if retry_after == wait
                    );
                    prop_assert!(is_same && is_right);
                }
                Some(Fault::ServerError { applied: false, .. } | Fault::HtmlPage { applied: false, .. }) => {
                    prop_assert!(is_same && answer.result.unwrap_err().outcome_unknown());
                }
                Some(Fault::Slow(time)) => prop_assert_eq!(answer.took, time),
                _ => {}
            }
        }
        // What was delayed happens once, or is refused by then.
        sim.advance(Duration::from_secs(60));
        prop_assert!(sim.is_settled());
        check(sim.world(), sim.now());
    }

    /// Tasks in a row, moved by moving the first one, on days with and without a holiday.
    #[test]
    fn dependents_keep_their_length_and_come_back(
        first in 2i64..40,
        lengths in prop::collection::vec(1i64..2000, 1..6),
        to in 0i64..60,
    ) {
        let (mut sim, ids) = Sim::small();
        let day = |days: i64| date(2026, 3, 2).checked_add(Span::new().days(days)).unwrap();
        let mut chain: Vec<Id> = Vec::new();
        for (n, minutes) in lengths.iter().enumerate() {
            let id = sim.outside().create_task(&ids.garden, "Link in a chain").unwrap();
            let start = day(first + 7 * n as i64);
            // Start on a working day, as Wrike would have moved it there.
            let weekday = i64::from(start.weekday().to_monday_zero_offset());
            let start = if weekday > 4 { start.checked_add(Span::new().days(7 - weekday)).unwrap() } else { start };
            sim.outside().set_dates(&id, Dates::length(start, *minutes)).unwrap();
            if let Some(before) = chain.last() {
                sim.outside().link(before, &id).unwrap();
            }
            chain.push(id);
        }
        let plan = |sim: &Sim| -> Vec<_> { chain.iter().map(|id| task(sim, id).dates.unwrap()).collect() };
        let before = plan(&sim);
        sim.handle(&dates(&chain[0], Dates::length(day(to), lengths[0]))).unwrap();
        let moved = plan(&sim);
        for (old, new) in before.iter().zip(&moved) {
            prop_assert_eq!(old.duration, new.duration);
            let due = new.due.unwrap();
            prop_assert!(due.date().weekday().to_monday_zero_offset() < 5, "due on {due}");
        }
        for (old, new) in before.iter().zip(&moved).skip(1) {
            prop_assert_eq!(old.start.cmp(&new.start), before[1].start.cmp(&moved[1].start));
        }
        let back = Dates::span(before[0].start.unwrap(), before[0].due.unwrap());
        sim.handle(&dates(&chain[0], back)).unwrap();
        prop_assert_eq!(plan(&sim), before);
    }
}

#[test]
fn random_worlds_are_consistent_and_have_the_size_asked_for() {
    for size in [0, 1, 2, 30, 500, 4000] {
        let sim = Sim::generated(size as u64, size);
        assert_eq!(sim.world().tasks().len(), size);
        check(sim.world(), sim.now());
    }
}

#[test]
fn a_generated_world_has_something_of_everything() {
    let sim = Sim::generated(7, 4000);
    let world = sim.world();
    let tasks = world.tasks();
    let count =
        |wanted: &dyn Fn(&wire::Task) -> bool| tasks.iter().filter(|task| wanted(task)).count();
    let kind = |task: &wire::Task| task.dates.as_ref().unwrap().kind.clone().unwrap();
    for (what, found) in [
        ("subtasks", count(&|task| task.super_task_ids != Some(vec![]))),
        ("only subtasks", count(&|task| task.parent_ids == Some(vec![]))),
        ("two folders", count(&|task| task.parent_ids.as_ref().unwrap().len() > 1)),
        ("two parent tasks", count(&|task| task.super_task_ids.as_ref().unwrap().len() > 1)),
        ("links", world.dependencies().len()),
        ("unscheduled", count(&|task| kind(task) == DatesType::Backlog)),
        ("milestones", count(&|task| kind(task) == DatesType::Milestone)),
        ("deleted", count(&|task| task.scope == Some(wire::ItemScope::RbTask))),
        ("files", world.attachments().len()),
        ("comments", world.comments().len()),
        ("time entries", world.timelogs().len()),
        ("approvals", world.approvals().len()),
    ] {
        assert!(found >= 20, "{found} {what}");
    }
    for known in wire::CustomFieldType::KNOWN {
        let fields = world.custom_fields();
        let field = fields.iter().find(|field| field.kind.as_ref() == Some(known)).unwrap();
        let has_it = |task: &wire::Task| {
            task.custom_fields.iter().flatten().any(|value| value.id == field.id)
        };
        assert!(count(&has_it) > 0, "nobody uses {known}");
    }
    // More than a page shares one second, which breaks a walk that only looks at the time.
    let mut seconds: BTreeMap<_, usize> = BTreeMap::new();
    tasks.iter().for_each(|task| *seconds.entry(task.updated_date).or_default() += 1);
    assert!(seconds.values().any(|count| *count > 1000));
}

#[test]
fn a_full_walk_of_a_large_world_is_fast_and_complete() {
    let mut sim = Sim::generated(1, 20_000);
    let live: BTreeSet<Id> = sim
        .world()
        .tasks()
        .into_iter()
        .filter(|task| task.scope == Some(wire::ItemScope::WsTask))
        .map(|task| task.id)
        .collect();
    let started = Instant::now();
    let found = walk(&mut sim, TaskListField::ALL);
    let took = started.elapsed();
    println!("{} tasks in {} requests, {took:?}", found.len(), sim.requests());
    assert_eq!(found.into_iter().collect::<BTreeSet<_>>(), live);
    let limit = if cfg!(debug_assertions) { 20 } else { 1 };
    assert!(took < Duration::from_secs(limit), "{took:?}");
}

#[test]
fn a_write_is_logged_once_with_the_request_that_caused_it() {
    let mut sim = busy(3, 60, 0.3);
    sim.faults().stop();
    sim.advance(Duration::from_secs(60));
    let created = sim.log().created(Entity::Task).len();
    let unique: BTreeSet<_> = sim.log().created(Entity::Task).into_iter().collect();
    assert_eq!(created, unique.len());
    for effect in sim.log().effects() {
        let owner = sim.log().entries().iter().find(|entry| entry.no == effect.no);
        assert!(owner.is_some() || !effect.by_client, "{effect:?}");
    }
}
