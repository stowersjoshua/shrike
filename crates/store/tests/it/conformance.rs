//! The checks that every backend has to pass, with nothing between them and the store.

use std::future::ready;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::support::World;
use jiff::{SignedDuration, Timestamp};
use model::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, EditBatch, EditId, Event,
    FolderCounts, FolderId, Receipt, Reply, Resolution, Scope, SearchHit, SearchQuery, SyncPhase,
    SyncStatus, TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};
use store::{ChangeSet, Reader, StoreError, Tx};

/// Writes go through the store and reads through a second connection, as in the application.
struct Direct {
    world: Mutex<World>,
    reader: Mutex<Reader>,
    listeners: Mutex<Vec<async_channel::Sender<Event>>>,
}

fn reply<T: Send + 'static>(result: Result<T, StoreError>) -> Reply<T> {
    Box::pin(ready(result.map_err(BackendError::from)))
}

impl Direct {
    fn new() -> Self {
        let world = World::with_tasks(3);
        let reader = Mutex::new(world.store.reader().unwrap());
        Self { world: Mutex::new(world), reader, listeners: Mutex::default() }
    }

    fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Reader) -> Result<T, StoreError>,
    ) -> Reply<T> {
        reply(f(&self.reader.lock().unwrap()))
    }

    fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut World) -> Result<(T, ChangeSet), StoreError>,
    ) -> Reply<T> {
        let mut world = self.world.lock().unwrap();
        world.now += SignedDuration::from_secs(1);
        reply(f(&mut world).map(|(out, changes)| {
            let mut events = Vec::new();
            if changes.catalog {
                events.push(Event::CatalogChanged);
            }
            if changes.tasks.reset || !changes.tasks.tasks.is_empty() {
                events.push(Event::Changed(changes.tasks));
            }
            events.extend(changes.attention.map(Event::Attention));
            for listener in self.listeners.lock().unwrap().iter() {
                for event in &events {
                    drop(listener.try_send(event.clone()));
                }
            }
            out
        }))
    }

    fn change<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Tx<'_>) -> Result<T, StoreError>,
    ) -> Reply<T> {
        self.write(|world| world.store.write(f))
    }
}

impl Backend for Direct {
    fn catalog(&self) -> Arc<Catalog> {
        self.reader.lock().unwrap().catalog().unwrap()
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        self.read(|r| r.tasks(scope))
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.read(|r| r.patch(scope, &ids))
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        self.read(Reader::folder_counts)
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        self.read(|r| r.detail(task)?.ok_or(StoreError::NotFound))
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.read(|r| r.search(&query))
    }

    fn submit(&self, batch: EditBatch) -> Reply<Receipt> {
        self.write(|w| w.store.submit(&batch, w.now))
    }

    fn undo(&self, token: UndoToken) -> Reply<Receipt> {
        self.write(|w| w.store.undo(token, w.now))
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        self.read(Reader::attention)
    }

    fn resolve(&self, edit: EditId, how: Resolution) -> Reply<()> {
        self.change(|tx| tx.resolve(edit, how))
    }

    fn set_viewing(&self, _scope: Option<Scope>, _task: Option<TaskId>) {}

    fn sync_now(&self) {}

    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()> {
        self.change(|tx| tx.set_synced(&spaces))
    }

    fn attachment_file(&self, _attachment: AttachmentId) -> Reply<PathBuf> {
        Box::pin(ready(Err(BackendError::Offline)))
    }

    fn load_local(&self, key: String) -> Reply<Option<String>> {
        self.read(|r| r.load_local(&key))
    }

    fn save_local(&self, key: String, value: String) -> Reply<()> {
        self.change(|tx| tx.save_local(&key, &value))
    }

    fn sync_status(&self) -> SyncStatus {
        let pending = self.world.lock().unwrap().store.view().pending_count().unwrap();
        SyncStatus { phase: SyncPhase::Offline, last_success: None::<Timestamp>, pending }
    }

    fn subscribe(&self) -> async_channel::Receiver<Event> {
        let (sender, receiver) = async_channel::unbounded();
        self.listeners.lock().unwrap().push(sender);
        receiver
    }
}

model::conformance_tests!(|| Arc::new(Direct::new()));
