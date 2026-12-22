//! Bugs and broken disks. The user must see that something is wrong, and no edit may get lost.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use model::{Backend, BackendError, Edit, EditBatch, Event, SyncPhase};
use store::{Store, StoreError, Trouble};

use super::standin::StandIn;
use super::{Bench, eventually, find, is_failed, pause, ready, submit, until, wait};
use crate::account::start_with;
use crate::engine::{Engine, Input, Maker, Step};
use crate::writer::{Command, Connector};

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

/// Puts an edit aside and breaks before it can say so. With a path, nobody can open the database
/// there afterward.
struct Forgetful {
    engine: StandIn,
    breaks: Arc<AtomicBool>,
    database: Arc<Mutex<Option<PathBuf>>>,
}

impl Engine for Forgetful {
    fn step(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        input: Input,
    ) -> Result<Step, StoreError> {
        if matches!(input, Input::Edited) && self.breaks.swap(false, Ordering::Relaxed) {
            let edits: Vec<_> = store.view().unsettled()?.iter().map(|intent| intent.id).collect();
            let trouble = Trouble::Rejected("Not today.".to_owned());
            store.write(|tx| tx.set_aside(&edits, &trouble))?;
            if let Some(path) = &*self.database.lock().unwrap() {
                fs::rename(path, path.with_extension("away")).unwrap();
                fs::create_dir(path).unwrap();
            }
            panic!("a bug in the engine");
        }
        self.engine.step(store, now, input)
    }
}

fn a_failure_hides_no_change(breaks_disk: bool) {
    let bench = Bench::new();
    let (breaks, database) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(None)));
    let for_engines = (breaks.clone(), database.clone());
    let maker = move || {
        let (breaks, database) = for_engines.clone();
        Maker::new(move || Forgetful {
            engine: StandIn::new(),
            breaks: breaks.clone(),
            database: database.clone(),
        })
    };
    let (_accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let path = bench.data().join("wrike.sqlite-wal");
    if breaks_disk {
        *database.lock().unwrap() = Some(path.clone());
    }

    let events = backend.subscribe();
    breaks.store(true, Ordering::Relaxed);
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    until(&backend, "the failure is shown", || is_failed(&backend).is_some());
    if breaks_disk {
        until(&backend, "the reason is shown", || {
            is_failed(&backend).is_some_and(|message| message.contains("disk"))
        });
        fs::remove_dir(&path).unwrap();
        fs::rename(path.with_extension("away"), &path).unwrap();
        while events.try_recv().is_ok() {}
        backend.sync_now();
    }
    let (attention, reset) = (Cell::new(false), Cell::new(false));
    eventually("views are told to ask again, and that somebody has to decide", || {
        while let Ok(event) = events.try_recv() {
            match event {
                Event::Attention(1) => attention.set(true),
                Event::Changed(changes) if changes.reset => reset.set(true),
                _ => {}
            }
        }
        attention.get() && reset.get()
    });
}

#[test]
fn a_failure_does_not_hide_an_edit_that_waits_for_the_user() {
    a_failure_hides_no_change(false);
}

#[test]
fn views_catch_up_when_the_disk_works_again() {
    a_failure_hides_no_change(true);
}

/// Waits in the middle of the first edit that it hears about, and counts them.
struct Slow {
    engine: StandIn,
    edits: Arc<AtomicUsize>,
    go_on: async_channel::Receiver<()>,
}

impl Engine for Slow {
    fn step(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        input: Input,
    ) -> Result<Step, StoreError> {
        if matches!(input, Input::Edited) {
            self.edits.fetch_add(1, Ordering::Relaxed);
            let _ = self.go_on.recv_blocking();
        }
        self.engine.step(store, now, input)
    }
}

/// An edit that is marked as sent but was not would be uncertain at the next start, and the user
/// asked about it for nothing.
#[test]
fn nothing_more_is_sent_while_closing() {
    let bench = Bench::new();
    let edits = Arc::new(AtomicUsize::new(0));
    let (go_on, waits) = async_channel::unbounded();
    let for_engines = edits.clone();
    let maker = move || {
        let (edits, go_on) = (for_engines.clone(), waits.clone());
        Maker::new(move || Slow {
            engine: StandIn::new(),
            edits: edits.clone(),
            go_on: go_on.clone(),
        })
    };
    let (accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let task = find(&backend, "Buy paint").unwrap();
    let answers: Vec<_> = (0..5)
        .map(|number| Edit::SetTitle(task, format!("Buy {number} pots")))
        .map(|edit| backend.submit(EditBatch::one("Test", edit)))
        .collect();
    eventually("the engine is busy", || edits.load(Ordering::Relaxed) == 1);
    let closing = accounts.close();
    pause(100);
    go_on.close();
    wait(closing).unwrap();
    for answer in answers {
        wait(answer).unwrap();
    }
    assert_eq!(edits.load(Ordering::Relaxed), 1, "the engine heard of edits it cannot send");
}

#[test]
fn a_client_that_could_not_be_made_is_made_later() {
    let bench = Bench::new();
    let (_accounts, backend) = bench.synced();
    let host: api::Host = format!("http://127.0.0.1:{}", bench.port).parse().unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let counted = attempts.clone();
    // As if there were no more file descriptors at the moment when the computer wakes up.
    let connector = Connector::new(move || {
        let is_broken = (1..4).contains(&counted.fetch_add(1, Ordering::Relaxed));
        let token = api::Token::new("sim-token");
        (!is_broken)
            .then(|| api::Client::new(host.clone(), &token, api::Timeouts::default()).unwrap())
    });
    backend.command(Command::Connect(connector));
    until(&backend, "synced", || backend.sync_status().phase == SyncPhase::Idle);
    backend.command(Command::Tell(Input::Awake));
    until(&backend, "it was tried", || attempts.load(Ordering::Relaxed) > 1);
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    until(&backend, "sent", || backend.unsent() == 0);
}

/// Breaks right after somebody deleted the database.
#[test]
fn a_failure_does_not_replace_a_deleted_database_by_an_empty_one() {
    let bench = Bench::new();
    let left = Arc::new(AtomicUsize::new(0));
    let for_engines = left.clone();
    let maker = move || {
        let left = for_engines.clone();
        Maker::new(move || Fragile { engine: StandIn::new(), left: left.clone(), panics: true })
    };
    let (_accounts, backend) = ready(wait(start_with(bench.settings(), maker)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
    let task = find(&backend, "Buy paint").unwrap();
    submit(&backend, Edit::SetTitle(task, "Buy tar".into()));
    until(&backend, "sent", || backend.unsent() == 0);
    let path = bench.data().join("wrike.sqlite");
    left.store(1, Ordering::Relaxed);
    fs::remove_file(&path).unwrap();
    // The engine hears about edits only after they were written, so tell it directly.
    backend.command(Command::Tell(Input::Edited));
    let is_told =
        || is_failed(&backend).is_some_and(|message| message.contains("nothing can be saved"));
    until(&backend, "the user is told", is_told);
    assert!(!path.exists());
}
