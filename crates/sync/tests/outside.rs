//! Tasks that are in no space. Old accounts have folders beside their spaces, a folder can be shared
//! without its space, and a task can be directly in the account's root folder. The user sees them
//! like all others, and whatever happens to them has to be noticed like everywhere else.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::collections::BTreeSet;

use api::request::{Dates, TaskScope};
use api::{Id, Request};
use common::{Run, count};
use jiff::civil::date;
use sim::{Fault, Sim, SmallWorld};
use sync::{Input, Options};

const HOUR: i64 = 3600;

/// The small world with a folder at the top.
struct World {
    run: Run,
    ids: SmallWorld,
    shed: Id,
    /// Two tasks in that folder, the first before the second.
    shelves: Id,
    hooks: Id,
    link: Id,
    /// Directly in the root folder.
    letter: Id,
    stamps: Id,
}

fn world() -> World {
    let (mut sim, ids) = Sim::small();
    let root = sim.world().root_folder().clone();
    let mut outside = sim.outside();
    let shed = outside.create_folder(&root, "Shed").unwrap();
    let shelves = outside.create_task(&shed, "Build shelves").unwrap();
    let hooks = outside.create_task(&shed, "Screw in hooks").unwrap();
    let letter = outside.create_task(&root, "Write a letter").unwrap();
    let stamps = outside.create_task(&root, "Buy stamps").unwrap();
    for (task, day) in [(&shelves, 9), (&hooks, 11), (&stamps, 16)] {
        let dates = Dates::span(date(2026, 3, day), date(2026, 3, day + 1));
        outside.set_dates(task, dates).unwrap();
    }
    let link = outside.link(&shelves, &hooks).unwrap();
    let mut run = Run::new(sim, Options::new(1));
    run.pass(600);
    run.check();
    run.sent.clear();
    World { run, ids, shed, shelves, hooks, link, letter, stamps }
}

fn leave_out(run: &mut Run, space: &Id) {
    let left = run.view().folder_by_remote(space).unwrap().unwrap();
    let mut spaces = run.view().catalog().unwrap().spaces.clone();
    spaces.retain(|id| *id != left);
    run.step(Input::SetSynced(spaces));
}

/// The folders whose ids were compared.
fn scans(run: &Run) -> Vec<Id> {
    let scan = |request: &Request| match request {
        // The recycle bin is a folder as well, but only its latest changes are asked for.
        Request::ListTasks { scope: TaskScope::Folder { id, .. }, query } => {
            query.updated_date.is_none().then(|| id.clone())
        }
        _ => None,
    };
    run.sent.iter().filter_map(|sent| scan(&sent.request)).collect()
}

fn reads_of(run: &Run, id: &Id) -> usize {
    count(run, |r| matches!(r, Request::GetTasks { ids, .. } if ids.contains(id)))
}

/// Wrike reports none of these as a change.
fn change_quietly(world: &mut World) {
    let mut outside = world.run.sim.outside();
    outside.erase_task(&world.letter).unwrap();
    outside.erase_task(&world.shelves).unwrap();
    outside.link(&world.hooks, &world.stamps).unwrap();
}

#[track_caller]
fn notices_everything(mut world: World) {
    change_quietly(&mut world);
    world.run.pass(HOUR + 1200);
    world.run.check();
    assert!(world.run.task(&world.shelves).is_none() && world.run.task(&world.letter).is_none());
    let links = world.run.view().detail(world.run.id(&world.hooks)).unwrap().unwrap().links;
    let ids: Vec<_> = links
        .iter()
        .map(|(link, _)| world.run.view().remote_id(store::Entity::Link(link.id)).unwrap().unwrap())
        .collect();
    assert_eq!(ids.len(), 1);
    assert_ne!(ids, [world.link], "the old link went with its task");
}

#[test]
fn what_happens_outside_of_all_spaces_is_noticed_within_an_hour() {
    notices_everything(world());
}

#[test]
fn one_list_replaces_those_of_all_spaces() {
    let mut world = world();
    world.run.pass(4 * HOUR);
    let root = world.run.sim.world().root_folder().clone();
    let scans = scans(&world.run);
    assert!((3..=5).contains(&scans.len()), "{scans:?}");
    assert!(scans.iter().all(|id| *id == root), "{scans:?}");
}

#[test]
fn an_account_that_does_not_list_its_root_folder_is_compared_in_parts() {
    for fault in [
        Fault::ServerError { code: 403, applied: false },
        Fault::ServerError { code: 500, applied: false },
    ] {
        let mut world = world();
        let root = world.run.sim.world().root_folder().clone();
        let id = root.clone();
        world.run.disturb = Some(Box::new(move |request| {
            let scope = TaskScope::Folder { id: id.clone(), descendants: true };
            matches!(request, Request::ListTasks { scope: asked, .. } if *asked == scope)
                .then_some(fault)
        }));
        // The first time takes longer, because one failure may be an accident.
        world.run.pass(HOUR + 1200);
        let listed: BTreeSet<Id> = scans(&world.run).into_iter().collect();
        let ids = &world.ids;
        let wanted = [&root, &ids.boatyard, &ids.garden, &world.shed].map(Id::clone);
        assert_eq!(listed, BTreeSet::from(wanted));
        let tries = scans(&world.run).iter().filter(|id| **id == root).count();
        assert!(tries <= 3, "asked {tries} times in vain");
        notices_everything(world);
    }
}

/// Somebody who leaves out a space still wants what is in none.
#[test]
fn tasks_outside_of_spaces_stay_when_a_space_is_left_out() {
    let mut world = world();
    let sand = world.ids.sand.clone();
    // This one is in the space that goes and in the folder that stays.
    let change =
        api::request::TaskChange { add_parents: vec![world.shed.clone()], ..Default::default() };
    let request = Request::UpdateTask { id: world.ids.oar_rack.clone(), change };
    world.run.sim.outside().request(&request).unwrap();
    world.run.pass(60);
    let boatyard = world.ids.boatyard.clone();
    leave_out(&mut world.run, &boatyard);
    let gone = |run: &Run| run.view().server_task(run.id(&sand)).unwrap().is_none();
    assert!(gone(&world.run));
    world.run.sent.clear();
    world.run.pass(3 * HOUR);
    assert!(gone(&world.run));
    assert_eq!(reads_of(&world.run, &sand), 0, "nobody asked for it");
    assert!(world.run.task(&world.ids.oar_rack).is_some());
    let root = world.run.sim.world().root_folder().clone();
    assert!(!scans(&world.run).contains(&root), "it would name what is not wanted");

    change_quietly(&mut world);
    world.run.pass(HOUR + 1200);
    for id in [&world.letter, &world.shelves] {
        assert!(world.run.task(id).is_none());
    }
    for id in [&world.stamps, &world.hooks, &world.ids.oar_rack, &world.ids.beans] {
        assert!(world.run.task(id).is_some());
    }

    let spaces = world.run.view().catalog().unwrap().spaces.clone();
    world.run.step(Input::SetSynced(spaces));
    world.run.pass(600);
    world.run.check();
}

/// What was read before the user left a space out must not bring its tasks back.
#[test]
fn a_list_that_is_on_its_way_does_not_bring_back_a_space() {
    let mut world = world();
    let boatyard = world.ids.boatyard.clone();
    world.run.disturb = Some(Box::new(|request| {
        matches!(request, Request::ListTasks { scope: TaskScope::Folder { .. }, .. })
            .then_some(Fault::Slow(std::time::Duration::from_secs(20)))
    }));
    world.run.pass_until(2 * HOUR, |run| !scans(run).is_empty());
    leave_out(&mut world.run, &boatyard);
    world.run.sent.clear();
    world.run.pass(HOUR / 2);
    assert_eq!(reads_of(&world.run, &world.ids.sand), 0);
}
