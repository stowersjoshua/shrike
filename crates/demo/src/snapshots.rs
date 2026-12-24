//! Copies of what the user saw at some moment. They last as long as the backend.

use std::future::ready;
use std::sync::{Arc, Mutex, PoisonError};

use jiff::Timestamp;
use model::{
    Backend, BackendError, Catalog, FolderCounts, Look, Past, Reply, Scope, SearchHit, SearchQuery,
    Snapshot, SnapshotId, TakenBy, TaskDetail, TaskId, TaskPatch, TaskSet, note_opened,
    superfluous_snapshots,
};

use crate::search;
use crate::world::World;

/// About what the real database takes for as many tasks.
const BYTES_PER_TASK: u64 = 4_000;

#[derive(Default)]
pub(crate) struct Snapshots {
    last: i64,
    /// Oldest first.
    all: Vec<(Snapshot, Arc<dyn Backend>)>,
    /// Latest first.
    opened: Vec<SnapshotId>,
}

impl Snapshots {
    pub(crate) fn list(&self) -> Vec<Snapshot> {
        self.all.iter().rev().map(|(about, _)| about.clone()).collect()
    }

    pub(crate) fn take(
        &mut self,
        world: &World,
        label: String,
        by: TakenBy,
        taken: Timestamp,
    ) -> Snapshot {
        self.last += 1;
        let tasks = u64::try_from(world.view().records.len()).unwrap_or(u64::MAX);
        let bytes = tasks.saturating_mul(BYTES_PER_TASK);
        let about = Snapshot { id: SnapshotId(self.last), taken, by, label, bytes };
        let then = Arc::new(Past::new(Then(Mutex::new(world.as_seen())), taken));
        self.all.push((about.clone(), then));
        for id in superfluous_snapshots(&self.list(), &self.opened) {
            self.delete(id);
        }
        about
    }

    pub(crate) fn delete(&mut self, id: SnapshotId) {
        self.all.retain(|(about, _)| about.id != id);
    }

    pub(crate) fn open(&mut self, id: SnapshotId) -> Result<Arc<dyn Backend>, BackendError> {
        let found = self.all.iter().find(|(about, _)| about.id == id);
        let then = found.map(|(_, then)| then.clone()).ok_or(BackendError::NotFound)?;
        note_opened(&mut self.opened, id);
        Ok(then)
    }
}

/// A world that nobody changes any more.
struct Then(Mutex<World>);

impl Then {
    fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&World) -> Result<T, BackendError>,
    ) -> Reply<T> {
        let world = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Box::pin(ready(work(&world)))
    }
}

impl Look for Then {
    fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(self.0.lock().unwrap_or_else(PoisonError::into_inner).catalog())
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        self.ask(|world| world.tasks(scope))
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.ask(|world| world.patch(scope, &ids))
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        self.ask(|world| Ok(world.view().folder_counts()))
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        self.ask(|world| world.detail(task))
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.ask(|world| Ok(search::run(world, &query)))
    }

    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        self.ask(|world| Ok(world.view().unread(tasks)))
    }
}
