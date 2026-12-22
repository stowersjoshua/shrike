//! Many threads at once, as views, dialogs and the network are in the application.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::thread;

use model::{Backend, Edit, EditBatch, Event, Scope, TaskId, TaskSet};
use proptest::prelude::*;

use super::{Bench, arc, find, folder, new_task, until, wait};

#[derive(Clone, Debug)]
enum Act {
    Create,
    Rename(usize),
    UndoLast,
    ReadAll,
    Search,
    Outside(usize),
    SyncNow,
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        3 => Just(Act::Create),
        5 => (0..100_usize).prop_map(Act::Rename),
        2 => Just(Act::UndoLast),
        2 => Just(Act::ReadAll),
        1 => Just(Act::Search),
        1 => (0..100_usize).prop_map(Act::Outside),
        1 => Just(Act::SyncNow),
    ]
}

/// A view that starts with a full set and then only asks for what changed.
fn follow(backend: &Arc<dyn Backend>, scope: Scope, stop: &async_channel::Receiver<()>) -> TaskSet {
    let events = backend.subscribe();
    let mut set = wait(backend.tasks(scope)).unwrap();
    let mut generation = 0;
    loop {
        // Asked first, because everything that was told before the end must still be read.
        let is_over = stop.is_closed();
        let event = match events.try_recv() {
            Ok(event) => event,
            Err(_) if is_over => return set,
            Err(_) => {
                thread::yield_now();
                continue;
            }
        };
        let Event::Changed(changes) = event else { continue };
        assert!(changes.generation >= generation, "changes come in order");
        generation = changes.generation;
        if changes.reset {
            set = wait(backend.tasks(scope)).unwrap();
        } else {
            set.apply(wait(backend.patch(scope, changes.tasks)).unwrap());
        }
    }
}

fn by_id(set: &TaskSet) -> BTreeMap<TaskId, String> {
    set.tasks.iter().map(|task| (task.id, task.title.clone())).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4, max_shrink_iters: 10, ..Default::default() })]

    /// What every thread did last is what everybody sees in the end, here and in Wrike, and views
    /// that only follow the events see the same as those that ask again.
    #[test]
    fn many_threads_agree_in_the_end(
        plans in prop::collection::vec(prop::collection::vec(act(), 1..10), 5),
    ) {
        let bench = Bench::new();
        let (accounts, backend) = bench.synced();
        let boatyard = folder(&backend, "Boatyard");
        let scope = Scope::Folder(boatyard);
        let shared = arc(backend.clone());
        let (going, stop) = async_channel::bounded::<()>(1);

        let mut expected = HashMap::new();
        let stop = &stop;
        let followed = thread::scope(|threads| {
            // Dropped when something panics as well, or the views would go on forever.
            let going = going;
            let views: Vec<_> = (0..3)
                .map(|_| threads.spawn(|| follow(&shared, scope, stop)))
                .collect();
            let people: Vec<_> = plans.iter().enumerate().map(|(person, plan)| {
                let (backend, bench) = (&shared, &bench);
                threads.spawn(move || {
                    // Each thread has its own tasks, so that it knows what they must be called.
                    let mut mine: Vec<(TaskId, String)> = Vec::new();
                    let mut last = None;
                    for (step, act) in plan.iter().enumerate() {
                        let title = format!("Rower{person} step {step}");
                        match act {
                            Act::Create => {
                                let batch = EditBatch::one("New", new_task(boatyard, &title));
                                let receipt = wait(backend.submit(batch)).unwrap();
                                mine.push((receipt.created[0], title));
                                last = None;
                            }
                            Act::Rename(which) if !mine.is_empty() => {
                                let which = which % mine.len();
                                let edit = Edit::SetTitle(mine[which].0, title.clone());
                                let receipt =
                                    wait(backend.submit(EditBatch::one("Rename", edit))).unwrap();
                                let old = std::mem::replace(&mut mine[which].1, title);
                                last = Some((receipt.undo, which, old));
                            }
                            Act::UndoLast => {
                                if let Some((token, which, old)) = last.take() {
                                    wait(backend.undo(token)).unwrap();
                                    mine[which].1 = old;
                                }
                            }
                            Act::Rename(_) | Act::ReadAll => {
                                let set = wait(backend.tasks(scope)).unwrap();
                                let seen = by_id(&set);
                                for (id, title) in &mine {
                                    assert_eq!(seen.get(id), Some(title), "own edits show at once");
                                }
                            }
                            Act::Search => {
                                let query = model::SearchQuery {
                                    text: format!("Rower{person}"),
                                    limit: 1000,
                                    full_text: false,
                                };
                                let hits = wait(backend.search(query)).unwrap();
                                for (id, title) in &mine {
                                    let target = model::SearchTarget::Task(*id);
                                    let hit = hits.iter().find(|hit| hit.target == target);
                                    assert_eq!(hit.map(|hit| &hit.title), Some(title));
                                }
                            }
                            Act::Outside(number) => {
                                let title = format!("Launch {number}");
                                let mut sim = bench.sim();
                                sim.outside().set_title(&bench.ids.launch, &title).unwrap();
                            }
                            Act::SyncNow => backend.sync_now(),
                        }
                    }
                    mine
                })
            }).collect();
            for person in people {
                expected.extend(person.join().unwrap());
            }
            until(&backend, "everything is sent", || backend.unsent() == 0);
            backend.sync_now();
            let launch = || bench.sim().world().task(&bench.ids.launch).unwrap().title.unwrap();
            until(&backend, "everything arrived", || find(&backend, &launch()).is_some());
            // Nothing changes any more. A write tells what was gathered until then.
            wait(backend.save_local("last".into(), "1".into())).unwrap();
            going.close();
            views.into_iter().map(|view| view.join()).collect::<Vec<_>>()
        });
        wait(accounts.close()).unwrap();
        drop((accounts, backend, shared));

        let (_accounts, backend) = bench.start();
        let fresh = by_id(&wait(backend.tasks(scope)).unwrap());
        for (id, title) in &expected {
            prop_assert_eq!(fresh.get(id), Some(title));
        }
        for view in followed {
            let view = view.expect("a view has a problem");
            prop_assert_eq!(&by_id(&view), &fresh);
        }
        let sim = bench.sim();
        let mut there: Vec<_> = sim.world().tasks().into_iter().filter_map(|t| t.title).collect();
        there.retain(|title| title.starts_with("Rower"));
        there.sort();
        let mut titles: Vec<_> = expected.into_values().collect();
        titles.sort();
        prop_assert_eq!(there, titles, "Wrike has each task once, with its last title");
    }
}
