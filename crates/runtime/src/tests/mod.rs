#![cfg(test)]
//! Tests with real threads, files and HTTP against the simulator. Nothing here touches the
//! owner's keyring or message bus.

mod accounts;
mod agents;
mod buses;
mod conformance;
mod disk;
mod end_to_end;
mod failures;
mod files;
mod leaving;
mod load;
mod log;
mod news;
mod repairs;
mod snapshots;
mod speed;
mod spelling;
mod stress;
mod updates;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use model::{Backend, Edit, EditBatch, FolderId, NewTask, Receipt, Scope, SyncPhase, TaskId};
use sim::http::{Options, Server};
use sim::{Sim, SmallWorld};
use tempfile::TempDir;

use crate::account::start_with;
use crate::engine::Maker;
use crate::{Accounts, LocalBackend, Settings, Start};

/// Long, because other tests run at the same time. Nothing waits longer than it has to.
const PATIENCE: Duration = Duration::from_secs(20);

/// Runs a future like the application would, but not forever.
fn wait<T>(future: impl Future<Output = T>) -> T {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    runtime
        .block_on(async { tokio::time::timeout(PATIENCE, future).await })
        .expect("there should be an answer by now")
}

/// Lets time pass, for something that must not happen.
fn pause(milliseconds: u64) {
    std::thread::park_timeout(Duration::from_millis(milliseconds));
}

/// Waits until something is true, whoever makes it so.
#[track_caller]
fn eventually(what: &str, is_true: impl Fn() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !is_true() {
        assert!(Instant::now() < end, "still not: {what}");
        pause(5);
    }
}

/// Waits until something is true. Looks at once, and then after every event.
#[track_caller]
fn until(backend: &LocalBackend, what: &str, is_true: impl Fn() -> bool) {
    until_within(PATIENCE, backend, what, is_true);
}

fn until_within(
    patience: Duration,
    backend: &LocalBackend,
    what: &str,
    is_true: impl Fn() -> bool,
) {
    let events = backend.subscribe();
    let end = Instant::now() + patience;
    while !is_true() {
        assert!(Instant::now() < end, "still not: {what}; {:?}", backend.sync_status());
        let event = async { tokio::time::timeout(Duration::from_millis(20), events.recv()).await };
        let _ = wait(event);
    }
}

fn engine() -> Maker {
    Maker::new(crate::engine::Syncing::new)
}

/// A simulator, and a directory for one application.
struct Bench {
    server: Option<Server>,
    port: u16,
    ids: SmallWorld,
    dir: TempDir,
}

impl Bench {
    fn new() -> Self {
        let (mut sim, ids) = Sim::small();
        // The engine for tests does not count its requests.
        sim.quirks().rate_limit = None;
        let server = serve(sim, 0);
        let port = server.address().port();
        Self { server: Some(server), port, ids, dir: tempfile::tempdir().unwrap() }
    }

    fn settings(&self) -> Settings {
        let address = format!("http://127.0.0.1:{}", self.port);
        Settings::in_dir(self.dir.path()).with_simulator(&address, "sim-token").unwrap()
    }

    fn start(&self) -> (Accounts, LocalBackend) {
        ready(wait(start_with(self.settings(), engine)).unwrap())
    }

    /// Started, and with everything from the simulator.
    fn synced(&self) -> (Accounts, LocalBackend) {
        let (accounts, backend) = self.start();
        until(&backend, "synced", || backend.sync_status().last_success.is_some());
        (accounts, backend)
    }

    fn sim(&self) -> std::sync::MutexGuard<'_, Sim> {
        self.server.as_ref().unwrap().sim()
    }

    /// Pulls the plug. The simulator remembers everything.
    fn disconnect(&mut self) -> Sim {
        let server = self.server.take().unwrap();
        let sim = server.sim().clone();
        drop(server);
        sim
    }

    fn reconnect(&mut self, sim: Sim) {
        self.server = Some(serve(sim, self.port));
    }

    /// Where the data of the only account is.
    fn data(&self) -> PathBuf {
        let mut places = std::fs::read_dir(self.dir.path().join("data")).unwrap();
        places.find_map(|entry| Some(entry.unwrap().path()).filter(|path| path.is_dir())).unwrap()
    }
}

fn serve(sim: Sim, port: u16) -> Server {
    let end = Instant::now() + PATIENCE;
    loop {
        // The port of the last server may take a moment to be free.
        match Server::start(sim.clone(), Options { port, ..Options::default() }) {
            Ok(server) => return server,
            Err(error) => assert!(Instant::now() < end, "{error}"),
        }
        std::thread::yield_now();
    }
}

#[track_caller]
fn ready(start: Start) -> (Accounts, LocalBackend) {
    match start {
        Start::Ready(accounts, backend) => (accounts, backend),
        other => panic!("not ready: {other:?}"),
    }
}

fn folder(backend: &LocalBackend, title: &str) -> FolderId {
    let catalog = backend.catalog();
    catalog.folders.values().find(|folder| folder.title == title).unwrap().id
}

fn titles(backend: &LocalBackend, folder: FolderId) -> Vec<(TaskId, String)> {
    let set = wait(backend.tasks(Scope::Folder(folder))).unwrap();
    set.tasks.iter().map(|task| (task.id, task.title.clone())).collect()
}

fn find(backend: &LocalBackend, title: &str) -> Option<TaskId> {
    let boatyard = folder(backend, "Boatyard");
    titles(backend, boatyard).into_iter().find(|(_, other)| other == title).map(|(id, _)| id)
}

fn new_task(folder: FolderId, title: &str) -> Edit {
    Edit::CreateTask(NewTask {
        title: title.to_owned(),
        folder: Some(folder),
        parent: None,
        status: None,
        schedule: model::Schedule::UNSCHEDULED,
        assignees: Vec::new(),
        importance: model::Importance::Normal,
        description: String::new(),
        place: None,
    })
}

fn submit(backend: &impl Backend, edit: Edit) -> Receipt {
    wait(backend.submit(EditBatch::one("Test", edit))).unwrap()
}

fn is_failed(backend: &impl Backend) -> Option<String> {
    match backend.sync_status().phase {
        SyncPhase::Failed { message } => Some(message),
        _ => None,
    }
}

fn arc(backend: LocalBackend) -> Arc<dyn Backend> {
    Arc::new(backend)
}
