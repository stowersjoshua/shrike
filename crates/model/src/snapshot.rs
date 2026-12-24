//! Copies of the local data, as it was at one moment. They are only read: to put something back,
//! compare and submit ordinary edits. The rules are in
//! `docs/adr/2026-12-24-snapshots-are-read-never-put-back.md`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, EditBatch, EditId, Event,
    FolderCounts, FolderId, Receipt, Reply, Resolution, Scope, SearchHit, SearchQuery, SyncPhase,
    SyncStatus, TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};

/// How many are kept of those that the user did not take, each kind for itself.
pub const KEPT_SNAPSHOTS: usize = 10;

/// How many of those that were opened last are spared, however old they are: whoever repairs
/// something from one may need it again, and the repair itself can lead to a new one.
pub const SPARED_SNAPSHOTS: usize = 3;

/// Names one for good. A later one has a larger number.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default,
)]
#[serde(transparent)]
pub struct SnapshotId(pub i64);

/// Who wanted it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TakenBy {
    /// It stays until the user deletes it.
    User,
    Agent,
    /// Taken unasked, before an agent changed something.
    Itself,
}

/// See [`Backend::snapshots`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub id: SnapshotId,
    pub taken: Timestamp,
    pub by: TakenBy,
    /// What it was taken for. Can be empty.
    pub label: String,
    /// On the disk.
    pub bytes: u64,
}

/// What is in the recycle bin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InBin {
    pub tasks: Vec<TaskId>,
    /// Each with the deleted folders that it was in last. One of them has to come back before it.
    /// There are none if it can come back at once.
    pub folders: HashMap<FolderId, Vec<FolderId>>,
}

/// Those that have to go so that no more than [`KEPT_SNAPSHOTS`] of each kind are left, besides
/// those in use. The user's are never among them. `opened` has the latest first.
pub fn superfluous_snapshots(all: &[Snapshot], opened: &[SnapshotId]) -> Vec<SnapshotId> {
    let spared = &opened[..opened.len().min(SPARED_SNAPSHOTS)];
    let mut too_many = Vec::new();
    for by in [TakenBy::Agent, TakenBy::Itself] {
        let mut ids: Vec<SnapshotId> =
            all.iter().filter(|one| one.by == by).map(|one| one.id).collect();
        ids.sort_unstable();
        ids.truncate(ids.len().saturating_sub(KEPT_SNAPSHOTS));
        too_many.extend(ids.into_iter().filter(|id| !spared.contains(id)));
    }
    too_many
}

/// Notes that one was opened, for [`superfluous_snapshots`].
pub fn note_opened(opened: &mut Vec<SnapshotId>, id: SnapshotId) {
    opened.retain(|one| *one != id);
    opened.insert(0, id);
    opened.truncate(SPARED_SNAPSHOTS);
}

/// What a snapshot can answer. The words are those of [`Backend`].
pub trait Look: Send + Sync {
    fn catalog(&self) -> Arc<Catalog>;
    fn tasks(&self, scope: Scope) -> Reply<TaskSet>;
    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch>;
    fn folder_counts(&self) -> Reply<FolderCounts>;
    fn detail(&self, task: TaskId) -> Reply<TaskDetail>;
    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>>;
    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>>;
}

/// A backend that only looks. Everything else is refused, so nothing can get lost in it.
#[derive(Debug)]
pub struct Past<L> {
    look: L,
    taken: Timestamp,
}

impl<L: Look> Past<L> {
    pub fn new(look: L, taken: Timestamp) -> Self {
        Self { look, taken }
    }
}

fn refuse<T: Send + 'static>() -> Reply<T> {
    let why = "A snapshot cannot be changed. Change the current data instead.";
    Box::pin(std::future::ready(Err(BackendError::Invalid(why.to_owned()))))
}

impl<L: Look> Backend for Past<L> {
    fn catalog(&self) -> Arc<Catalog> {
        self.look.catalog()
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        self.look.tasks(scope)
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.look.patch(scope, ids)
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        self.look.folder_counts()
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        self.look.detail(task)
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.look.search(query)
    }

    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        self.look.unread(tasks)
    }

    fn submit(&self, _: EditBatch) -> Reply<Receipt> {
        refuse()
    }

    fn undo(&self, _: UndoToken) -> Reply<Receipt> {
        refuse()
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn resolve(&self, _: EditId, _: Resolution) -> Reply<()> {
        refuse()
    }

    fn set_viewing(&self, _: Option<Scope>, _: Option<TaskId>) {}

    fn sync_now(&self) {}

    fn set_synced(&self, _: Vec<FolderId>) -> Reply<()> {
        refuse()
    }

    fn attachment_file(&self, _: AttachmentId) -> Reply<PathBuf> {
        let why = "A snapshot has no files. Look in the current data.";
        Box::pin(std::future::ready(Err(BackendError::Invalid(why.to_owned()))))
    }

    /// Drafts and settings are not part of a snapshot.
    fn load_local(&self, _: String) -> Reply<Option<String>> {
        Box::pin(std::future::ready(Ok(None)))
    }

    fn save_local(&self, _: String, _: String) -> Reply<()> {
        refuse()
    }

    fn sync_status(&self) -> SyncStatus {
        SyncStatus { phase: SyncPhase::Offline, last_success: Some(self.taken), pending: 0 }
    }

    /// Nothing ever happens here.
    fn subscribe(&self) -> async_channel::Receiver<Event> {
        async_channel::bounded(1).1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_oldest_that_nobody_took_by_hand_are_superfluous() {
        let one = |id, by| Snapshot {
            id: SnapshotId(id),
            taken: Timestamp::UNIX_EPOCH,
            by,
            label: String::new(),
            bytes: 0,
        };
        let mut all: Vec<Snapshot> = (0..20).map(|id| one(id, TakenBy::User)).collect();
        all.extend((20..32).rev().map(|id| one(id, TakenBy::Itself)));
        all.extend((32..42).map(|id| one(id, TakenBy::Agent)));
        assert_eq!(superfluous_snapshots(&all, &[]), [SnapshotId(20), SnapshotId(21)]);
        all.push(one(42, TakenBy::Agent));
        let superfluous = superfluous_snapshots(&all, &[]);
        assert_eq!(superfluous, [SnapshotId(32), SnapshotId(20), SnapshotId(21)]);
        // Not while somebody looks into one, but that ends some time.
        let mut opened = Vec::new();
        for id in [20, 32, 5, 20, 41] {
            note_opened(&mut opened, SnapshotId(id));
        }
        assert_eq!(opened, [SnapshotId(41), SnapshotId(20), SnapshotId(5)]);
        assert_eq!(superfluous_snapshots(&all, &opened), [SnapshotId(32), SnapshotId(21)]);
    }
}
