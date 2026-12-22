//! Bugs and broken disks. The user must see that something is wrong, and no edit may get lost.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jiff::Timestamp;
use model::{Backend, BackendError, Edit, SyncPhase};
use store::{Store, StoreError};

use super::standin::StandIn;
use super::{Bench, find, is_failed, ready, submit, until, wait};
use crate::account::start_with;
use crate::engine::{Engine, Input, Maker, Step};

/// Fails on the first edits it hears about.
struct Fragile {
    engine: StandIn,
    left: Arc<AtomicUsize>,
    panics: bool,
}

impl Engine for Fragile {
    fn step(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        input: Input,
    ) -> Result<Step, StoreError> {
        let fails = matches!(input, Input::Edited)
            && self
                .left
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok();
        assert!(!(fails && self.panics), "a bug in the engine");
        if fails {
            return Err(StoreError::Damaged("a row".into()));
        }
        self.engine.step(store, now, input)
    }
}

fn a_failure_is_shown_and_overcome(panics: bool) {
    let bench = Bench::new();
    let left = Arc::new(AtomicUsize::new(0));
    let for_engines = left.clone();
    let maker = move || {
        let left = for_engines.clone();
        Maker::new(move || Fragile { engine: StandIn::new(), left: left.clone(), panics })
    };
    let (_accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());

    left.store(1, Ordering::Relaxed);
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    until(&backend, "the failure is shown", || is_failed(&backend).is_some());
    let message = is_failed(&backend).unwrap();
    assert!(message.contains("Your edits are kept"), "{message}");

    // Everything but syncing goes on.
    assert_eq!(find(&backend, "Buy tar"), Some(task));
    submit(&backend, Edit::SetTitle(task, "Buy more tar".into()));
    assert_eq!(find(&backend, "Buy more tar"), Some(task));
    assert!(is_failed(&backend).is_some());

    // It would start again by itself after five seconds. The user is faster.
    backend.sync_now();
    until(&backend, "sent", || backend.unsent() == 0);
    until(&backend, "fine again", || backend.sync_status().phase == SyncPhase::Idle);
    let on_server = bench.sim().world().task(&bench.ids.buy_paint).unwrap();
    assert_eq!(on_server.title.as_deref(), Some("Buy more tar"));
}

#[test]
fn a_panic_in_the_engine_is_shown_and_overcome() {
    a_failure_is_shown_and_overcome(true);
}

#[test]
fn an_error_in_the_engine_is_shown_and_overcome() {
    a_failure_is_shown_and_overcome(false);
}

#[test]
fn a_failed_engine_starts_again_by_itself() {
    let bench = Bench::new();
    let left = Arc::new(AtomicUsize::new(1));
    let maker = move || {
        let left = left.clone();
        Maker::new(move || Fragile { engine: StandIn::new(), left: left.clone(), panics: true })
    };
    let (_accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    until(&backend, "sent", || backend.unsent() == 0);
    assert_eq!(is_failed(&backend), None);
}

#[test]
fn after_closing_every_call_gets_an_error() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let task = find(&backend, "Buy paint").unwrap();
    wait(accounts.close()).unwrap();
    let edit = model::EditBatch::one("Test", Edit::SetTitle(task, "Too late".into()));
    assert!(matches!(wait(backend.submit(edit)), Err(BackendError::Storage(_))));
    assert!(matches!(wait(backend.detail(task)), Err(BackendError::Storage(_))));
    let kept = wait(backend.keep_file("a.txt".into(), vec![1]));
    assert!(matches!(kept, Err(BackendError::Storage(_))));
}

#[test]
fn edits_of_the_last_moment_are_saved() {
    let bench = Bench::new();
    let (accounts, backend) = bench.synced();
    let task = find(&backend, "Buy paint").unwrap();
    // Nobody waits for these answers.
    for number in 0..50 {
        let edit = Edit::SetTitle(task, format!("Buy {number} pots"));
        drop(backend.submit(model::EditBatch::one("Test", edit)));
    }
    wait(accounts.close()).unwrap();
    drop((accounts, backend));
    let (_accounts, backend) = bench.start();
    assert_eq!(find(&backend, "Buy 49 pots"), Some(task));
}
