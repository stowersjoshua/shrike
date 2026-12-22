//! More work at once than a person can make. The caller is the main thread, which must not wait.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use model::{Backend, Edit, EditBatch, Scope, SearchQuery, SyncPhase};

use super::{Bench, find, folder, new_task, submit, until, wait};
use crate::engine::Input;
use crate::writer::Command;

const EDITS: usize = 300;

/// What the slowest single call took.
#[derive(Default)]
struct Slowest(Duration, &'static str);

impl Slowest {
    fn time<T>(&mut self, name: &'static str, call: impl FnOnce() -> T) -> T {
        let begin = Instant::now();
        let value = call();
        let took = begin.elapsed();
        if took > self.0 {
            *self = Self(took, name);
        }
        value
    }
}

#[test]
fn no_call_waits_for_the_work_that_others_asked_for() {
    let mut bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let sim = bench.disconnect();
    let boatyard = folder(&backend, "Boatyard");
    let scope = Scope::Folder(boatyard);
    let task = find(&backend, "Buy paint").unwrap();
    let _never_reads = backend.subscribe();

    let mut slowest = Slowest::default();
    let mut replies = Vec::new();
    for number in 0..EDITS {
        let batch = EditBatch::one("Test", new_task(boatyard, &format!("Rope {number}")));
        replies.push(slowest.time("submit", || backend.submit(batch)));
        // A cable with a loose contact.
        let network = Command::Tell(Input::Network(number % 2 == 1));
        slowest.time("network", || backend.command(network));
        slowest.time("set_viewing", || backend.set_viewing(Some(scope), Some(task)));
        slowest.time("sync_now", || backend.sync_now());
        if number % 10 == 0 {
            // Nobody waits for these.
            drop(slowest.time("tasks", || backend.tasks(scope)));
            drop(slowest.time("detail", || backend.detail(task)));
            let query = SearchQuery { text: "Rope".into(), limit: 50, full_text: true };
            drop(slowest.time("search", || backend.search(query)));
        }
        slowest.time("catalog", || backend.catalog());
        slowest.time("sync_status", || backend.sync_status());
        slowest.time("unsent", || backend.unsent());
    }
    println!("the slowest call was {} with {:?}", slowest.1, slowest.0);
    // Far more than it is, because the machine that tests this has other things to do as well.
    assert!(slowest.0 < Duration::from_millis(100), "{} took {:?}", slowest.1, slowest.0);
    for reply in replies {
        wait(reply).unwrap();
    }
    until(&backend, "the network is back", || backend.unsent() == EDITS);

    bench.reconnect(sim);
    backend.sync_now();
    // Sending all of them takes longer than a minute, because Wrike allows only so many requests.
    until(&backend, "many are sent", || backend.unsent() < EDITS - 20);
    wait(accounts.close()).unwrap();
    let there = bench.sim().world().tasks().into_iter().filter_map(|task| task.title);
    let there: Vec<_> = there.filter(|title| title.starts_with("Rope ")).collect();
    assert!(there.len() + backend.unsent() >= EDITS, "each is there or still waits");
    assert_eq!(there.iter().collect::<HashSet<_>>().len(), there.len(), "none is there twice");
}

#[test]
fn a_pasted_file_that_waits_does_not_slow_down_every_edit() {
    let mut bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let _sim = bench.disconnect();
    until(&backend, "offline", || backend.sync_status().phase == SyncPhase::Offline);
    let boatyard = folder(&backend, "Boatyard");
    let task = find(&backend, "Buy paint").unwrap();
    let path = wait(backend.keep_file("Pasted.png".into(), b"a picture".to_vec())).unwrap();
    submit(&backend, Edit::AddAttachment { task, path });
    let time = |count: usize| {
        let begin = Instant::now();
        let edits = (0..count).map(|_| new_task(boatyard, "Rope"));
        let batches = edits.map(|edit| backend.submit(EditBatch::one("Test", edit)));
        batches.collect::<Vec<_>>().into_iter().for_each(|reply| drop(wait(reply).unwrap()));
        begin.elapsed()
    };
    let first = time(100);
    time(1000);
    let last = time(100);
    println!("{first:?}, and with many waiting {last:?}");
    assert!(last < first * 4, "{last:?} instead of {first:?}");
}
