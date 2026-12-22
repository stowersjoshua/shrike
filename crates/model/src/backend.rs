//! The only door between the user interface and the data side.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use jiff::Timestamp;

use crate::{
    AttachmentId, AttentionItem, Catalog, EditBatch, EditId, FolderId, Receipt, Resolution, Scope,
    SearchHit, SearchQuery, TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};

/// An answer that arrives later. Await it on the GTK main context; it never blocks the caller.
pub type Reply<T> = Pin<Box<dyn Future<Output = Result<T, BackendError>> + Send + 'static>>;

/// Reads local data and accepts edits. No method waits for the network, except where noted.
///
/// Views follow one pattern: subscribe, ask for a [`TaskSet`], show it, and on
/// [`Event::Changed`] ask for a [`TaskPatch`] with the ids that changed.
///
/// An implementation has to pass the checks in `model::conformance`.
pub trait Backend: Send + Sync {
    /// The current reference data. Cheap; call it again after [`Event::CatalogChanged`].
    fn catalog(&self) -> Arc<Catalog>;

    fn tasks(&self, scope: Scope) -> Reply<TaskSet>;

    /// Answers for every id that was asked, either as present or as absent.
    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch>;

    /// [`BackendError::NotFound`] for an unknown task.
    fn detail(&self, task: TaskId) -> Reply<TaskDetail>;

    /// Finds what contains every word, or a word that begins with it, ignoring case.
    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>>;

    /// Stores the edits and shows them in every view. Sending happens later.
    /// Either all edits are accepted or none. An edit that [`crate::replay::check`] refuses gives
    /// [`BackendError::Invalid`], and one of an unknown task [`BackendError::NotFound`].
    fn submit(&self, batch: EditBatch) -> Reply<Receipt>;

    /// Reverts a batch: unsent edits are dropped, sent ones are reversed with new edits.
    /// Edits made after the batch stay.
    /// The returned receipt undoes the undo.
    fn undo(&self, token: UndoToken) -> Reply<Receipt>;

    /// Edits that failed or conflict, oldest first.
    fn attention(&self) -> Reply<Vec<AttentionItem>>;

    fn resolve(&self, edit: EditId, how: Resolution) -> Reply<()>;

    /// Tells the sync engine what is on screen, so that it is refreshed first.
    fn set_viewing(&self, scope: Option<Scope>, task: Option<TaskId>);

    /// Checks for changes now instead of at the next interval.
    fn sync_now(&self);

    /// Chooses which spaces are kept in sync.
    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()>;

    /// Path of a local copy, downloading it first if needed. Waits for the network.
    fn attachment_file(&self, attachment: AttachmentId) -> Reply<PathBuf>;

    /// Small local state that never leaves this computer: stars, recent items, saved views.
    /// Values are JSON owned by the caller; use keys like `view/12` or `stars`.
    fn load_local(&self, key: String) -> Reply<Option<String>>;

    fn save_local(&self, key: String, value: String) -> Reply<()>;

    /// What the last [`Event::Sync`] said, for a view that has only just subscribed. Cheap.
    fn sync_status(&self) -> SyncStatus;

    /// Every subscriber gets every event. Dropping the receiver unsubscribes.
    fn subscribe(&self) -> async_channel::Receiver<Event>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Local data changed, by the user or by a sync.
    Changed(Changes),
    CatalogChanged,
    Sync(SyncStatus),
    /// The number of entries in [`Backend::attention`] changed.
    Attention(usize),
}

/// What changed. With `reset`, reload everything; the other fields are then empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub generation: u64,
    /// Tasks whose row, links, membership or detail changed, including deleted ones.
    pub tasks: Vec<TaskId>,
    pub reset: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncStatus {
    pub phase: SyncPhase,
    /// When everything on screen was last known to match Wrike.
    pub last_success: Option<Timestamp>,
    /// Edits not yet confirmed by Wrike.
    pub pending: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncPhase {
    Idle,
    /// Progress is known only for a first full sync.
    Syncing {
        done: u32,
        total: Option<u32>,
    },
    Offline,
    /// Wrike asked us to slow down.
    Throttled,
    /// The token was refused. Local data and unsent edits are kept.
    NeedsSignIn,
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("this item no longer exists")]
    NotFound,
    /// The edit makes no sense, for example an empty title. The text is shown to the user.
    #[error("{0}")]
    Invalid(String),
    #[error("not available while offline")]
    Offline,
    #[error("local storage failed: {0}")]
    Storage(String),
}
