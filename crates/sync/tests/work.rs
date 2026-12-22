//! How much a step has to do. Counted in steps of SQLite's virtual machine, which are the same in
//! every run, so these tests do not depend on how fast or busy the computer is.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use common::Run;
use model::{Edit, EditBatch, Scope, TaskId};
use sim::Sim;
use sync::{Activity, Input, Options};

fn tasks(run: &Run) -> Vec<TaskId> {
    let view = run.view();
    let mut ids = Vec::new();
    for space in &view.catalog().unwrap().spaces {
        ids.extend(view.tasks(Scope::Folder(*space)).unwrap().tasks.iter().map(|task| task.id));
    }
    ids.sort();
    ids.dedup();
    ids
}

/// An account with this many tasks, all loaded, and a counter.
fn loaded(count: usize) -> (Run, Vec<TaskId>, Arc<AtomicU64>) {
    let mut sim = Sim::generated(1, count);
    sim.quirks().rate_limit = None;
    let mut run = Run::fast(sim, Options::new(1));
    run.pass(300);
    let ids = tasks(&run);
    assert!(ids.len() > count * 8 / 10, "{} of {count}", ids.len());
    let work = run.store().count_work().unwrap();
    (run, ids, work)
}

fn submit(run: &mut Run, edits: Vec<Edit>) {
    let now = run.now();
    run.store().submit(&EditBatch { label: "Many".into(), edits }, now).unwrap();
}

/// The work of every input that has nothing to do with edits.
fn idle_steps(waiting: usize, new: bool) -> Vec<(String, u64)> {
    let (mut run, ids, work) = loaded(1100);
    let folder = *run.view().catalog().unwrap().spaces.first().unwrap();
    run.offline = true;
    run.step(Input::Network(false));
    let edits = ids.iter().take(waiting).map(|id| {
        if new {
            common::new_task_in(folder, &format!("New {}", id.0))
        } else {
            Edit::SetTitle(*id, format!("Mine {}", id.0))
        }
    });
    submit(&mut run, edits.collect());
    run.step(Input::Tick);
    run.pass(700);
    let inputs = [
        Input::Tick,
        Input::Viewing { scope: Some(Scope::Folder(folder)), task: None },
        Input::Viewing { scope: None, task: Some(ids[3]) },
        Input::Activity(Activity::Idle),
        Input::Activity(Activity::Active),
        Input::Network(false),
        Input::Network(true),
        Input::SyncNow,
    ];
    let mut steps = Vec::new();
    for input in inputs {
        let name = format!("{input:?}");
        let before = work.load(Ordering::Relaxed);
        run.step(input);
        steps.push((name, work.load(Ordering::Relaxed) - before));
    }
    steps
}

#[test]
fn waiting_edits_cost_nothing_while_nothing_happens_to_them() {
    let none = idle_steps(0, false);
    for new in [false, true] {
        for ((name, alone), (_, among)) in none.iter().zip(idle_steps(1000, new)) {
            assert!(
                among <= alone + 50,
                "{name} takes {alone} steps without edits and {among} with 1000 (new: {new})"
            );
        }
    }
}

/// How much is done until this many titles have arrived, for each of them.
fn work_per_title(count: usize) -> u64 {
    let (mut run, ids, work) = loaded(1100);
    let edits = ids.iter().take(count).map(|id| Edit::SetTitle(*id, "Many".into()));
    submit(&mut run, edits.collect());
    let before = work.load(Ordering::Relaxed);
    run.step(Input::Tick);
    run.pass_until(3600, |run| run.status().pending == 0);
    (work.load(Ordering::Relaxed) - before) / count as u64
}

#[test]
fn an_edit_costs_the_same_however_many_wait() {
    let (few, many) = (work_per_title(100), work_per_title(800));
    assert!(many <= few + few / 2, "{few} steps for each of 100 and {many} for each of 800");
}

/// An hour in which nothing happens.
#[test]
fn a_check_costs_the_same_however_many_tasks_there_are() {
    let quiet_hour = |count| {
        let (mut run, _, work) = loaded(count);
        run.pass(900);
        let (steps, sent) = (work.load(Ordering::Relaxed), run.sent.len());
        // Between two comparisons of all ids.
        run.pass(600);
        (work.load(Ordering::Relaxed) - steps) / (run.sent.len() - sent) as u64
    };
    let (small, large) = (quiet_hour(200), quiet_hour(2000));
    assert!(
        large < 2 * small + 100,
        "{small} steps for a request with 200 tasks, {large} with 2000"
    );
}
