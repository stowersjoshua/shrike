//! The demo, without the tasks of spaces that are not kept on this computer. The demo itself only
//! notes which these are.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_channel::Receiver;
use model::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, DownloadProgress, EditBatch,
    EditId, Event, FolderCounts, FolderId, InBin, Receipt, Reply, Resolution, Scope, SearchHit,
    SearchQuery, Snapshot, SnapshotId, SyncStatus, TakenBy, Task, TaskDetail, TaskId, TaskPatch,
    TaskSet, UndoToken,
};

pub struct LeftOut {
    pub inner: Arc<dyn Backend>,
    /// A folder that is in another one since. No edit does that, only Wrike.
    pub moved: Arc<Mutex<Option<(FolderId, FolderId)>>>,
    /// A folder that is not shared with the user. Rows still name it.
    pub unshared: Arc<Mutex<Option<FolderId>>>,
    /// Like `moved`, for the title of a space.
    pub renamed: Arc<Mutex<Option<(FolderId, String)>>>,
}

impl LeftOut {
    pub fn new(inner: Arc<dyn Backend>) -> Self {
        let (moved, unshared, renamed) = Default::default();
        Self { inner, moved, unshared, renamed }
    }
}

/// Whether nothing of it is in a space that is kept.
fn is_left_out(catalog: &Catalog, task: &Task) -> bool {
    let kept: Vec<FolderId> =
        catalog.synced.iter().flat_map(|space| catalog.folders_under(*space)).collect();
    !task.folders.is_empty() && !task.folders.iter().any(|id| kept.contains(id))
}

macro_rules! pass_on {
    ($(fn $name:ident($($argument:ident: $type:ty),*) $(-> $out:ty)?;)*) => {
        impl Backend for LeftOut {
            $(fn $name(&self, $($argument: $type),*) $(-> $out)? {
                self.inner.$name($($argument),*)
            })*

            fn catalog(&self) -> Arc<Catalog> {
                let mut catalog = self.inner.catalog();
                if let Some((folder, into)) = *self.moved.lock().unwrap() {
                    let folders = &mut Arc::make_mut(&mut catalog).folders;
                    folders.get_mut(&folder).unwrap().parents = vec![into];
                }
                if let Some(folder) = *self.unshared.lock().unwrap() {
                    let folders = &mut Arc::make_mut(&mut catalog).folders;
                    folders.remove(&folder);
                    folders.values_mut().for_each(|one| one.children.retain(|id| *id != folder));
                }
                if let Some((folder, title)) = self.renamed.lock().unwrap().clone() {
                    let folders = &mut Arc::make_mut(&mut catalog).folders;
                    folders.get_mut(&folder).unwrap().title = title;
                }
                catalog
            }

            fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
                let (reply, catalog) = (self.inner.tasks(scope), self.inner.catalog());
                Box::pin(async move {
                    let mut set = reply.await?;
                    set.tasks.retain(|task| !is_left_out(&catalog, task));
                    Ok(set)
                })
            }

            fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
                let (reply, catalog) = (self.inner.patch(scope, ids), self.inner.catalog());
                Box::pin(async move {
                    let mut patch = reply.await?;
                    let is_out = |task: &Task| is_left_out(&catalog, task);
                    let out: Vec<TaskId> =
                        patch.present.iter().filter(|t| is_out(t)).map(|t| t.id).collect();
                    patch.present.retain(|task| !out.contains(&task.id));
                    patch.absent.extend(out);
                    Ok(patch)
                })
            }

            fn open_snapshot(&self, id: SnapshotId) -> Reply<Arc<dyn Backend>> {
                let reply = self.inner.open_snapshot(id);
                // With what was kept then.
                Box::pin(async move { Ok(Arc::new(LeftOut::new(reply.await?)) as Arc<dyn Backend>) })
            }

            fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
                let (reply, catalog) = (self.inner.detail(task), self.inner.catalog());
                Box::pin(async move {
                    match reply.await? {
                        detail if is_left_out(&catalog, &detail.task) => Err(BackendError::NotFound),
                        detail => Ok(detail),
                    }
                })
            }
        }
    };
}

pass_on! {
    fn folder_counts() -> Reply<FolderCounts>;
    fn search(query: SearchQuery) -> Reply<Vec<SearchHit>>;
    fn submit(batch: EditBatch) -> Reply<Receipt>;
    fn undo(token: UndoToken) -> Reply<Receipt>;
    fn attention() -> Reply<Vec<AttentionItem>>;
    fn resolve(edit: EditId, how: Resolution) -> Reply<()>;
    fn set_viewing(scope: Option<Scope>, task: Option<TaskId>);
    fn sync_now();
    fn set_synced(spaces: Vec<FolderId>) -> Reply<()>;
    fn attachment_file(attachment: AttachmentId) -> Reply<PathBuf>;
    fn attachment_progress(attachment: AttachmentId) -> Receiver<DownloadProgress>;
    fn snapshots() -> Reply<Vec<Snapshot>>;
    fn take_snapshot(label: String, by: TakenBy) -> Reply<Snapshot>;
    fn unread(tasks: Vec<TaskId>) -> Reply<Vec<TaskId>>;
    fn in_bin(tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin>;
    fn was_synced() -> Reply<bool>;
    fn load_local(key: String) -> Reply<Option<String>>;
    fn save_local(key: String, value: String) -> Reply<()>;
    fn sync_status() -> SyncStatus;
    fn subscribe() -> Receiver<Event>;
}
