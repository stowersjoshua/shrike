//! The only door between the user interface and the data side.

use std::collections::HashMap;
use std::future::Future;
use std::ops::Range;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use jiff::Timestamp;

use crate::{
    AttachmentId, AttentionItem, Catalog, ContactId, EditBatch, EditId, FolderId, InBin, Receipt,
    Resolution, Scope, SearchHit, SearchQuery, Snapshot, SnapshotId, TakenBy, TaskDetail, TaskId,
    TaskPatch, TaskSet, UndoToken,
};

/// Open tasks in each folder; see [`Backend::folder_counts`].
pub type FolderCounts = HashMap<FolderId, u32>;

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

    /// How many open tasks each folder has, for the list of folders. Like the tasks of its scope,
    /// they include subtasks and what is in folders below, each once. A folder without any is
    /// left out, and so is one whose tasks are not kept here.
    ///
    /// Reads no tasks into memory, so it can be asked again after each [`Event::Changed`] and
    /// [`Event::CatalogChanged`].
    fn folder_counts(&self) -> Reply<FolderCounts>;

    /// [`BackendError::NotFound`] for an unknown task.
    fn detail(&self, task: TaskId) -> Reply<TaskDetail>;

    /// Finds what contains every word, or a word that begins with it, ignoring case.
    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>>;

    /// Stores the edits and shows them in every view. Sending happens later.
    /// Either all edits are accepted or none. An edit that [`crate::replay::check`] refuses gives
    /// [`BackendError::Invalid`], and one of an unknown task [`BackendError::NotFound`]. The same
    /// goes for folders and [`crate::replay::check_folder`]. An edit can name a folder that an
    /// earlier one of the batch creates; see [`Edit::fill_in_folder`](crate::Edit::fill_in_folder).
    fn submit(&self, batch: EditBatch) -> Reply<Receipt>;

    /// Reverts a batch: unsent edits are dropped, sent ones are reversed with new edits.
    /// Edits made after the batch stay.
    /// The returned receipt undoes the undo. Tasks and folders that come back have their old ids.
    ///
    /// Taking back a new folder deletes it, so that is refused with [`BackendError::Invalid`] while
    /// something else is in it. Then nothing of the batch is reverted, and the token stays good.
    fn undo(&self, token: UndoToken) -> Reply<Receipt>;

    /// Edits that failed or conflict, oldest first.
    fn attention(&self) -> Reply<Vec<AttentionItem>>;

    fn resolve(&self, edit: EditId, how: Resolution) -> Reply<()>;

    /// What others did that concerns the user, oldest first. Everything is given out once and
    /// never again, also after a restart, so only the part that tells the user may ask. Something
    /// new comes with an [`Event::Changed`].
    ///
    /// What was there before the first sync is no news, and neither is what the user did.
    fn take_news(&self) -> Reply<Vec<News>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    /// Tells the sync engine what is on screen, so that it is refreshed first. Nothing at all
    /// means that nobody is looking, as while the window is hidden: checks then become rare.
    fn set_viewing(&self, scope: Option<Scope>, task: Option<TaskId>);

    /// Checks for changes now instead of at the next interval.
    fn sync_now(&self);

    /// Chooses which spaces are kept in sync.
    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()>;

    /// Path of a local copy, downloading it first if needed. Waits for the network. From now on the
    /// file counts as opened, so it stays longer than one that was only fetched ahead.
    ///
    /// Dropping the answer before it is there gives the download up, unless somebody else waits
    /// for the same file.
    ///
    /// Small files of the task that [`Self::set_viewing`] names are fetched ahead, without a word
    /// if that fails, and files that nobody uses are deleted again. The rules are in
    /// `docs/adr/2026-12-22-files-stay-while-they-are-used.md`.
    fn attachment_file(&self, attachment: AttachmentId) -> Reply<PathBuf>;

    /// How far the download of a file is, for whoever waits for it: the latest state at once if
    /// there is one, then each new one. States that nobody read in time are left out. The channel
    /// closes with the end of the download, whatever became of it, and at once if there is none.
    /// So ask for the file first.
    fn attachment_progress(
        &self,
        attachment: AttachmentId,
    ) -> async_channel::Receiver<DownloadProgress> {
        let _ = attachment;
        async_channel::bounded(1).1
    }

    /// What the local copies of files take. Files that Wrike does not have yet are not counted.
    fn file_use(&self) -> Reply<FileUse> {
        Box::pin(std::future::ready(Ok(FileUse::default())))
    }

    /// Changes how much they may take, and deletes at once what is too much. The limit stays after
    /// a restart. The answer is what they take then.
    fn set_file_limit(&self, bytes: u64) -> Reply<FileUse> {
        let _ = bytes;
        self.file_use()
    }

    /// Deletes all local copies, except those that a program may be about to open. In Wrike the
    /// files stay, and they are downloaded again when somebody opens them. The answer is what is
    /// left.
    fn forget_files(&self) -> Reply<FileUse> {
        self.file_use()
    }

    /// Path of a small picture of it, at most 400 pixels wide, for showing it in a list. Waits
    /// for the network. [`BackendError::NotFound`] if Wrike has none, as for most documents.
    ///
    /// A backend without small pictures gives the file itself.
    fn attachment_preview(&self, attachment: AttachmentId) -> Reply<PathBuf> {
        self.attachment_file(attachment)
    }

    /// Which files of a task the pictures in its description are, by their addresses. The answers are
    /// in the same order, with [`BackendError::NotFound`] for an address that names no file of this
    /// task, which includes everything on other servers. Asks Wrike about an address that is new,
    /// never the address itself; if that fails, the answers for the others are still there. The
    /// rules are in `docs/adr/2026-12-23-pictures-are-files-of-the-task.md`.
    fn pictures(
        &self,
        task: TaskId,
        addresses: Vec<String>,
    ) -> Reply<Vec<Result<AttachmentId, BackendError>>> {
        let _ = task;
        Box::pin(std::future::ready(Ok(vec![Err(BackendError::NotFound); addresses.len()])))
    }

    /// Stores content that has no file yet, such as a pasted picture, so that
    /// [`crate::Edit::AddAttachment`] can name it. When the answer arrives it is safe on disk.
    /// The file is called `name`, without the characters that no file name may have. It stays
    /// until Wrike has it and is then deleted.
    ///
    /// The checks are in [`crate::conformance_file_tests`]. A backend without files of its own
    /// refuses.
    fn keep_file(&self, name: String, bytes: Vec<u8>) -> Reply<PathBuf> {
        let _ = (name, bytes);
        let refusal = "Pasted content cannot be attached here. Save it as a file and attach that.";
        Box::pin(std::future::ready(Err(BackendError::Invalid(refusal.to_owned()))))
    }

    /// Waits until a version of the application can be installed that is newer than `than`. That
    /// may be never, and what goes wrong is tried again without a word. Dropping the answer
    /// ends the asking. The rules are in
    /// `docs/adr/2026-12-22-new-versions-are-announced-by-github.md`.
    fn newer_version(&self, than: String) -> Reply<NewVersion> {
        let _ = than;
        Box::pin(std::future::pending())
    }

    /// Where the words are that are spelled wrong, as bytes of `text` and in its order. What is no
    /// ordinary word, such as an address or a name of a person in the catalog, is never wrong, and
    /// neither is a word that touches [`NO_TEXT`]. Without a dictionary nothing is wrong.
    ///
    /// Everything stays on this computer. The rules are in
    /// `docs/adr/2026-12-23-spelling-uses-the-dictionaries-of-the-system.md`.
    fn misspelled(&self, text: String) -> Reply<Vec<Range<usize>>> {
        let _ = text;
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    /// What may have been meant by a word that is wrong, the best first. A handful at most.
    fn corrections(&self, word: String) -> Reply<Vec<String>> {
        let _ = word;
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    /// From now on this word is right, also after a restart and in other programs that use the
    /// same list.
    fn learn_word(&self, word: String) -> Reply<()> {
        let _ = word;
        let refusal = "There is no dictionary to add it to.";
        Box::pin(std::future::ready(Err(BackendError::Invalid(refusal.to_owned()))))
    }

    /// Which dictionaries there are. Looks again for those that were missing before.
    fn dictionaries(&self) -> Reply<Dictionaries> {
        Box::pin(std::future::ready(Ok(Dictionaries::default())))
    }

    /// The copies of the local data that can be opened, latest first.
    fn snapshots(&self) -> Reply<Vec<Snapshot>> {
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    /// Copies everything that is shown now, also edits that were not sent yet. Work goes on
    /// meanwhile. Drafts, saved views and other local values are left out.
    ///
    /// Of those that the user did not take, the oldest go; see [`crate::superfluous_snapshots`].
    ///
    /// The checks are in [`crate::conformance_snapshot_tests`]. A backend without snapshots
    /// refuses.
    fn take_snapshot(&self, label: String, by: TakenBy) -> Reply<Snapshot> {
        let _ = (label, by);
        let refusal = "Snapshots cannot be taken here.";
        Box::pin(std::future::ready(Err(BackendError::Invalid(refusal.to_owned()))))
    }

    /// It is fine if there is none.
    fn delete_snapshot(&self, id: SnapshotId) -> Reply<()> {
        let _ = id;
        Box::pin(std::future::ready(Ok(())))
    }

    /// The data as it was then. The answer reads like this backend and refuses every edit. What is
    /// in both has the same id. [`BackendError::Invalid`] says what is wrong with one that is
    /// damaged.
    fn open_snapshot(&self, id: SnapshotId) -> Reply<Arc<dyn Backend>> {
        let _ = id;
        Box::pin(std::future::ready(Err(BackendError::NotFound)))
    }

    /// Those of the tasks whose description was not read from Wrike yet. An empty one means nothing
    /// there.
    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        let _ = tasks;
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    /// Those of the tasks and folders that are in Wrike's recycle bin, so that
    /// [`crate::Edit::RestoreTask`] and [`crate::Edit::RestoreFolder`] bring them back.
    fn in_bin(&self, tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin> {
        let _ = (tasks, folders);
        Box::pin(std::future::ready(Ok(InBin::default())))
    }

    /// Whether everything was loaded from Wrike at least once. Until then, what is missing means
    /// nothing. Unlike [`SyncStatus::last_success`], this is known before there is a connection.
    fn was_synced(&self) -> Reply<bool> {
        Box::pin(std::future::ready(Ok(self.sync_status().last_success.is_some())))
    }

    /// Small local state that never leaves this computer: stars, recent items, saved views.
    /// Values are JSON owned by the caller; use keys like `view/12` or `stars`.
    fn load_local(&self, key: String) -> Reply<Option<String>>;

    fn save_local(&self, key: String, value: String) -> Reply<()>;

    /// What the last [`Event::Sync`] said, for a view that has only just subscribed. Cheap.
    fn sync_status(&self) -> SyncStatus;

    /// Every subscriber gets every event. Dropping the receiver unsubscribes.
    fn subscribe(&self) -> async_channel::Receiver<Event>;
}

/// See [`Backend::attachment_progress`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    /// Bytes that are here.
    pub done: u64,
    /// `None` if Wrike did not say.
    pub total: Option<u64>,
}

/// See [`Backend::file_use`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileUse {
    pub files: usize,
    pub bytes: u64,
    /// In bytes.
    pub limit: u64,
}

/// Stands for something in a text that is not to be read, such as a picture, a mention or code.
/// See [`Backend::misspelled`].
pub const NO_TEXT: char = '\u{fffc}';

/// See [`Backend::dictionaries`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dictionaries {
    /// Those in use, such as "en_US". A word is right if one of them has it.
    pub in_use: Vec<String>,
    /// Languages of the desktop without one.
    pub missing: Vec<NoDictionary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoDictionary {
    /// Such as "en_US".
    pub language: String,
    /// The package of Fedora that has it, if there is one.
    pub package: Option<String>,
    /// Why the one that is there cannot be used.
    pub problem: Option<String>,
}

/// See [`Backend::newer_version`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewVersion {
    /// Such as "0.4.0".
    pub number: String,
    /// What is new, as one paragraph of plain text. Can be empty.
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Local data changed, by the user or by a sync.
    Changed(Changes),
    /// Reference data changed, by a sync or by an edit of a folder. If tasks changed with it, this
    /// comes first, so that nobody meets a task in a folder they do not know.
    CatalogChanged,
    Sync(SyncStatus),
    /// The number of entries in [`Backend::attention`] changed.
    Attention(usize),
}

/// See [`Backend::take_news`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct News {
    pub task: TaskId,
    /// As it is now, in plain text.
    pub task_title: String,
    pub what: NewsKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewsKind {
    /// The task is now assigned to the user. Wrike does not say by whom.
    Assigned,
    /// A comment mentions the user, by name or as part of a group.
    Mentioned {
        /// The author of the comment, if Wrike told.
        by: Option<ContactId>,
        /// The comment in plain text, without what it quotes.
        text: String,
    },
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

/// What is left of a name when it can only be a file in the folder it is put in. For
/// [`Backend::keep_file`], and for files that others have named.
pub fn safe_file_name(name: &str) -> String {
    let name: String =
        name.chars().map(|c| if c == '/' || c.is_control() { '_' } else { c }).collect();
    // File systems allow 255 bytes, and the ending is worth more than the rest.
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() && ending.len() <= 16 => (stem, ending),
        _ => (name.as_str(), ""),
    };
    let stem = stem.trim_matches(['.', ' ']);
    let stem = if stem.is_empty() { "File" } else { stem };
    let short = &stem[..stem.floor_char_boundary(200)];
    if ending.is_empty() { short.to_owned() } else { format!("{short}.{ending}") }
}
