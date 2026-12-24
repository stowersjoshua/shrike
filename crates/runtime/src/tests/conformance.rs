//! The checks that every backend has to pass, with and without a server.

use std::sync::Arc;

use async_channel::Receiver;
use model::{
    AttachmentId, AttentionItem, Backend, Catalog, DownloadProgress, EditBatch, EditId, Event,
    FileUse, FolderCounts, FolderId, InBin, NewVersion, News, Receipt, Reply, Resolution, Scope,
    SearchHit, SearchQuery, Snapshot, SnapshotId, SyncStatus, TakenBy, TaskDetail, TaskId,
    TaskPatch, TaskSet, UndoToken,
};

use super::{Bench, wait};
use crate::{Accounts, LocalBackend};

/// Keeps the directory and the server as long as the backend is used.
struct Held {
    backend: LocalBackend,
    accounts: Accounts,
    _bench: Bench,
}

impl Held {
    fn online() -> Arc<dyn Backend> {
        let bench = Bench::new();
        let (accounts, backend) = bench.synced();
        Arc::new(Self { backend, accounts, _bench: bench })
    }

    /// Synced once, and then alone.
    fn offline() -> Arc<dyn Backend> {
        let mut bench = Bench::new();
        let (accounts, backend) = bench.synced();
        bench.disconnect();
        Arc::new(Self { backend, accounts, _bench: bench })
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = wait(self.accounts.close());
    }
}

/// Passes everything on.
macro_rules! pass_on {
    ($(fn $name:ident($($argument:ident: $type:ty),*) $(-> $out:ty)?;)*) => {
        impl Backend for Held {
            $(fn $name(&self, $($argument: $type),*) $(-> $out)? {
                self.backend.$name($($argument),*)
            })*
        }
    };
}

pass_on! {
    fn catalog() -> Arc<Catalog>;
    fn tasks(scope: Scope) -> Reply<TaskSet>;
    fn patch(scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch>;
    fn folder_counts() -> Reply<FolderCounts>;
    fn detail(task: TaskId) -> Reply<TaskDetail>;
    fn search(query: SearchQuery) -> Reply<Vec<SearchHit>>;
    fn submit(batch: EditBatch) -> Reply<Receipt>;
    fn undo(token: UndoToken) -> Reply<Receipt>;
    fn attention() -> Reply<Vec<AttentionItem>>;
    fn resolve(edit: EditId, how: Resolution) -> Reply<()>;
    fn take_news() -> Reply<Vec<News>>;
    fn set_viewing(scope: Option<Scope>, task: Option<TaskId>);
    fn sync_now();
    fn set_synced(spaces: Vec<FolderId>) -> Reply<()>;
    fn attachment_file(attachment: AttachmentId) -> Reply<std::path::PathBuf>;
    fn attachment_preview(attachment: AttachmentId) -> Reply<std::path::PathBuf>;
    fn attachment_progress(attachment: AttachmentId) -> Receiver<DownloadProgress>;
    fn pictures(task: TaskId, addresses: Vec<String>) -> Reply<Vec<Result<AttachmentId, model::BackendError>>>;
    fn file_use() -> Reply<FileUse>;
    fn set_file_limit(bytes: u64) -> Reply<FileUse>;
    fn forget_files() -> Reply<FileUse>;
    fn keep_file(name: String, bytes: Vec<u8>) -> Reply<std::path::PathBuf>;
    fn newer_version(than: String) -> Reply<NewVersion>;
    fn snapshots() -> Reply<Vec<Snapshot>>;
    fn take_snapshot(label: String, by: TakenBy) -> Reply<Snapshot>;
    fn delete_snapshot(id: SnapshotId) -> Reply<()>;
    fn open_snapshot(id: SnapshotId) -> Reply<Arc<dyn Backend>>;
    fn unread(tasks: Vec<TaskId>) -> Reply<Vec<TaskId>>;
    fn in_bin(tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin>;
    fn was_synced() -> Reply<bool>;
    fn load_local(key: String) -> Reply<Option<String>>;
    fn save_local(key: String, value: String) -> Reply<()>;
    fn sync_status() -> SyncStatus;
    fn subscribe() -> Receiver<Event>;
}

mod offline {
    model::conformance_tests!(super::Held::offline);
}

mod offline_files {
    model::conformance_file_tests!(super::Held::offline);
}

mod offline_snapshots {
    model::conformance_snapshot_tests!(super::Held::offline);
}

/// While the engine sends the edits and fetches everything again and again.
mod online_files {
    model::conformance_file_tests!(super::Held::online);
}
