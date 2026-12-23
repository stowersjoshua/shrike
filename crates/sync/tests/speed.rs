//! Measurements, which prove nothing by themselves. Run them with
//! `./dev/run cargo test --release -p sync --test speed -- --ignored --nocapture --test-threads 1`.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(clippy::print_stdout, clippy::allow_attributes, reason = "measurements")]

mod common;

use std::time::{Duration, Instant};

use api::{Id, Request};
use common::{Run, count};
use jiff::civil::date;
use model::{Edit, EditBatch, Schedule, Scope, SyncPhase, TaskId};
use sim::{Access, Sim};
use sync::{Input, Options};

const TASKS: usize = 50_000;

fn say(run: &mut Run, what: &str) {
    run.slow.sort();
    println!(
        "{what}: {} requests, steps took {:?} together, the longest {:?}, {} of more than 50 ms",
        run.sent.len(),
        run.busy,
        run.longest,
        run.slow.len()
    );
    for (took, kind) in run.slow.iter().rev().take(4) {
        println!("    {took:?} {kind}");
    }
    run.slow.clear();
    run.sent.clear();
    run.busy = Duration::ZERO;
    run.longest = Duration::ZERO;
}

fn memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    status.lines().filter(|line| line.starts_with("VmRSS")).collect()
}

fn loaded(tasks: usize) -> Run {
    let sim = Sim::generated(1, tasks);
    println!("simulator alone: {}", memory());
    let mut run = Run::fast(sim, Options::new(1));
    let from = run.now();
    run.pass_until(4 * 3600, |run| {
        run.status().last_success.is_some() && run.status().phase == SyncPhase::Idle
    });
    println!("{tasks} tasks are here after {:?}, {}", run.now().duration_since(from), memory());
    say(&mut run, "first load");
    run
}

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

#[test]
#[ignore = "a measurement"]
fn many_tasks() {
    let mut run = loaded(TASKS);
    run.pass(3600);
    say(&mut run, "an hour in use");
    let copy = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("speed-store");
    drop(std::fs::remove_dir_all(&copy));
    std::fs::create_dir_all(&copy).unwrap();
    for file in std::fs::read_dir(run.dir()).unwrap().flatten() {
        if file.path().is_file() {
            std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
        }
    }
    println!("store copied to {}", copy.display());
    let ids = tasks(&run);
    println!("{} tasks in all spaces", ids.len());

    run.submit(Edit::SetTitle(ids[17], "Mine".into()));
    run.pass(60);
    say(&mut run, "one title, a minute");

    for count in [100, 500, 1000, 2000] {
        let edits = ids.iter().skip(100).take(count);
        let edits = edits.map(|id| Edit::SetTitle(*id, format!("Many {count}"))).collect();
        let now = run.now();
        let before = Instant::now();
        run.store().submit(&EditBatch { label: "Many".into(), edits }, now).unwrap();
        println!("the store took {:?} to accept {count}", before.elapsed());
        run.step(Input::Tick);
        say(&mut run, "first step after it");
        let from = run.now();
        run.pass_until(2 * 3600, |run| run.pending() == 0);
        println!("{count} titles are sent after {:?}", run.now().duration_since(from));
        say(&mut run, "sending them");
    }
}

/// Before a task is deleted, the store looks for its subtasks and their links. That must not take
/// longer the more tasks there are. In a release build, sending 100 deletions takes about 0.2 s and
/// putting one of 500 back in line less than a millisecond. When the store went through all tasks, that
/// was 46 s and 4.9 s.
#[test]
#[ignore = "a measurement"]
fn many_deletions() {
    let mut run = loaded(19_600);
    let ids = tasks(&run);
    println!("{} tasks in all spaces", ids.len());
    let mut undo = None;
    for (from, count) in [(0, 100), (1000, 500)] {
        let edits = ids.iter().skip(from).take(count).map(|id| Edit::DeleteTask(*id)).collect();
        let (now, before) = (run.now(), Instant::now());
        let batch = EditBatch { label: "Delete".into(), edits };
        let token = run.store().submit(&batch, now).unwrap().0.undo;
        println!("the store took {:?} to accept {count}", before.elapsed());
        if count == 500 {
            let first = run.view().unsettled().unwrap()[0].id;
            run.store().write(|tx| tx.mark_sending(&[first])).unwrap();
            let before = Instant::now();
            run.store().write(|tx| tx.requeue(&[first], None, true)).unwrap();
            println!("the store took {:?} to put one of {count} back in line", before.elapsed());
        }
        run.pass_until(2 * 3600, |run| run.pending() == 0);
        say(&mut run, &format!("sending {count} deletions"));
        undo = Some(token);
    }
    let (now, before) = (run.now(), Instant::now());
    run.store().undo(undo.unwrap(), now).unwrap();
    let edits = run.view().unsettled().unwrap();
    let links = edits.iter().filter(|edit| edit.comes_back).count();
    println!("the store took {:?} to bring them and {links} links back", before.elapsed());
    run.pass(2 * 3600);
    println!("{} questions", run.attention().len());
    say(&mut run, "bringing the last ones back");
}

/// Restart with everything on disk.
#[test]
#[ignore = "a measurement"]
fn restart() {
    let mut run = loaded(TASKS);
    let before = Instant::now();
    run.crash();
    println!("opening the store and the first step: {:?}", before.elapsed());
    say(&mut run, "restart");
}

#[test]
#[ignore = "a measurement"]
fn long_chain() {
    for length in [50, 100, 200, 400] {
        let mut run = loaded(2000);
        let ids: Vec<_> = tasks(&run).into_iter().take(length).collect();
        let remote: Vec<_> = {
            let view = run.view();
            ids.iter()
                .map(|id| view.remote_id(store::Entity::Task(*id)).unwrap().unwrap())
                .collect()
        };
        let mut linked = 0;
        for pair in remote.windows(2) {
            linked += usize::from(run.sim.outside().link(&pair[0], &pair[1]).is_ok());
        }
        run.pass(900);
        run.step(Input::SyncNow);
        run.pass(900);
        say(&mut run, &format!("{linked} links arrive"));
        run.submit(Edit::SetSchedule(
            ids[0],
            Schedule::Planned {
                start: date(2026, 6, 1).at(9, 0, 0, 0),
                due: date(2026, 6, 3).at(17, 0, 0, 0),
                duration: 480,
                work_on_weekends: false,
            },
        ));
        say(&mut run, "moving the first task, first step");
        let from = run.now();
        run.pass_until(3600, |run| run.pending() == 0);
        println!("sent after {:?}", run.now().duration_since(from));
        run.pass(300);
        say(&mut run, "the five minutes after it");
    }
}

/// How many requests and how much time it takes until tasks are gone that are no longer shared.
#[test]
#[ignore = "a measurement"]
fn a_folder_that_is_no_longer_shared() {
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
