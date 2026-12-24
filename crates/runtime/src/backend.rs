//! The backend that the interface talks to. It only hands work to other threads.

use std::fmt;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use async_channel::Receiver;
use model::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, Dictionaries, DownloadProgress,
    EditBatch, EditId, Event, FileUse, FolderCounts, FolderId, InBin, NewVersion, News, Receipt,
    Reply, Resolution, Scope, SearchHit, SearchQuery, Snapshot, SnapshotId, SyncStatus, TakenBy,
    TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};
use spelling::Speller;
use store::{ChangeSet, Store, StoreError};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::carrier::Carrier;
use crate::disk::Lock;
use crate::engine::{Input, Maker, SPACES_CHOSEN};
use crate::files::{Downloads, Form, Keeper, Kept, Pictures, fetch_ahead};
use crate::queue::{Lane, Queue};
use crate::readers::{self, Readers};
use crate::releases::Releases;
use crate::secrets::Prompt;
use crate::settings::Settings;
use crate::shared::Shared;
use crate::snapshots::Snapshots;
use crate::working::Working;
use crate::writer::{Command, Done, Notes, Writer, write};
use crate::{AccountError, answer, clock, disk, signals};

/// The longest pause, as a multiple of the first one, before asking a keyring again that is there
/// but does not answer.
const LONGEST_PAUSE: u32 = 32;

/// How long to wait before asking the keyring again by itself, if at all. `silent` is how often it
/// has not answered before.
fn pause_after(why: &AccountError, silent: u32, first: Duration) -> Option<Duration> {
    match why {
        // Asking whether there is one costs nothing.
        AccountError::NoKeyring => Some(first),
        AccountError::KeyringSilent => {
            Some(first * 2_u32.saturating_pow(silent).min(LONGEST_PAUSE))
        }
        // The user has to do something, or has just said no.
        _ => None,
    }
}

/// How many bytes files may take, if the user has chosen that.
const FILE_LIMIT: &str = "runtime/file-limit";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The data of one account. Clones are the same backend.
///
/// It works from the moment it exists, with what is on this computer. Syncing begins as soon as
/// the keyring has given the token. If that fails, [`Backend::sync_status`] says why, and
/// [`Backend::sync_now`] tries again.
///
/// Await [`crate::Accounts::close`] before the application ends, or an edit of the last
/// milliseconds may not be saved yet.
#[derive(Clone, Debug)]
pub struct LocalBackend(Arc<Inner>);

struct Inner {
    shared: Arc<Shared>,
    queue: Arc<Queue<Command>>,
    readers: Readers,
    downloads: Arc<Downloads>,
    pictures: Arc<Pictures>,
    kept: Kept,
    speller: Arc<Speller>,
    snapshots: Arc<Snapshots>,
    /// What uses the directories of the account outside of the threads.
    working: Arc<Working>,
    /// `None` if nobody is to be asked for new versions.
    releases: Option<Releases>,
    tokio: Handle,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// What goes on until the end: listening to the system, and asking the keyring.
    tasks: Mutex<Vec<AbortHandle>>,
    /// Somebody wants to sync, but there is no token yet.
    token_wanted: Arc<Notify>,
    /// Before a keyring that could not be asked is asked again.
    keyring_pause: Duration,
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inner").field("shared", &self.shared).finish_non_exhaustive()
    }
}

/// What a backend needs to know about its place.
pub(crate) struct Place {
    /// For the database and what must not be lost.
    pub data: PathBuf,
    pub cache: PathBuf,
    /// Whether the server is on this computer, so that the network does not matter.
    pub is_local: bool,
    /// Held as long as a thread uses the database.
    pub lock: Arc<Lock>,
}

impl LocalBackend {
    /// Opens the database and answers once it can be read. Waits for the disk, so not for the
    /// main thread.
    pub(crate) async fn open(
        place: Place,
        settings: &Settings,
        maker: Maker,
    ) -> Result<Self, AccountError> {
        disk::private_dir(&place.data)?;
        let tokio = Handle::current();
        let queue = Arc::new(Queue::default());
        let shared = Arc::new(Shared::new());
        let kept = Kept::new(place.data.join("pasted"));
        let carrier = Carrier::new(tokio.clone(), queue.clone());
        let (writer, opened) = Writer::start(
            place.data.clone(),
            queue.clone(),
            shared.clone(),
            carrier,
            maker,
            kept.clone(),
            place.lock,
        )?;
        opened.await?;
        let (readers, mut threads) = Readers::start(&place.data)?;
        threads.push(writer);

        let to_engine = queue.clone();
        let is_local = place.is_local;
        let tell = move |input| {
            if !(is_local && matches!(input, Input::Network(_))) {
                to_engine.add(Lane::Rest, Command::Tell(input));
            }
        };
        let told = shared.clone();
        let tell_metered = move |is_metered| told.set_metered(is_metered);
        let bus = settings.system_bus.clone();
        let listening = tokio.spawn(signals::listen(bus, tell, tell_metered));

        let working = Arc::new(Working::default());
        let copies = place.data.join("snapshots");
        let snapshots = Arc::new(Snapshots::new(copies, readers.clone(), working.clone()));
        let notes = Notes(queue.clone());
        let chosen = notes.load(FILE_LIMIT).await.ok().flatten().and_then(|text| text.parse().ok());
        let limit = chosen.unwrap_or(settings.cache_limit);
        let (to_ask, to_know) = (readers.clone(), shared.clone());
        let downloads = Downloads::new(place.cache, limit, to_ask, to_know, working.clone());
        let downloads = Arc::new(downloads);
        let ahead = tokio.spawn(fetch_ahead(downloads.clone()));
        let pictures = Arc::new(Pictures::new(downloads.clone(), notes.clone()));
        let keeper = Keeper { downloads: downloads.clone(), glance: settings.glance, notes };
        let keeping = tokio.spawn(keeper.run());
        Ok(Self(Arc::new(Inner {
            shared,
            queue,
            readers,
            downloads,
            pictures,
            kept,
            speller: Arc::new(Speller::new(settings.spelling.clone())),
            snapshots,
            working,
            releases: Releases::new(settings),
            tokio,
            threads: Mutex::new(threads),
            tasks: Mutex::new([listening, ahead, keeping].map(|task| task.abort_handle()).into()),
            token_wanted: Arc::default(),
            keyring_pause: settings.keyring.pause,
        })))
    }

    /// Asks for the token until there is one: whenever the user wants to sync, and by itself if
    /// the keyring was not there or did not answer, because it can start later than the
    /// application.
    ///
    /// The keyring may show its prompt once each time that the user wants to sync, and never again
    /// by itself, however often it is asked.
    pub(crate) fn look_for_token<F>(
        &self,
        at_once: bool,
        find: impl Fn(Arc<Prompt>) -> F + Send + 'static,
    ) where
        F: Future<Output = Command> + Send,
    {
        let first_pause = self.0.keyring_pause;
        let (queue, shared) = (self.0.queue.clone(), self.0.shared.clone());
        let wanted = self.0.token_wanted.clone();
        if at_once {
            wanted.notify_one();
        }
        let looking = self.0.tokio.spawn(async move {
            // How long until it is asked by itself.
            let mut pause = None;
            let mut silent = 0;
            let mut prompt = Arc::new(Prompt::once());
            loop {
                let is_wanted = match pause {
                    Some(pause) => tokio::time::timeout(pause, wanted.notified()).await.is_ok(),
                    None => {
                        wanted.notified().await;
                        true
                    }
                };
                if is_wanted {
                    prompt = Arc::new(Prompt::once());
                    silent = 0;
                }
                pause = None;
                if shared.client().is_none() {
                    let command = find(prompt.clone()).await;
                    if let Command::Unconnected(why) = &command {
                        pause = pause_after(why, silent, first_pause);
                        silent += u32::from(*why == AccountError::KeyringSilent);
                    }
                    queue.add(Lane::Rest, command);
                }
            }
        });
        lock(&self.0.tasks).push(looking.abort_handle());
    }

    /// Edits that Wrike does not have: on their way, or waiting for a decision. Signing out loses
    /// them. Cheap.
    pub fn unsent(&self) -> usize {
        self.0.shared.status().pending + self.0.shared.attention()
    }

    pub(crate) fn command(&self, command: Command) {
        self.0.queue.add(Lane::Rest, command);
    }

    /// For keeping one of them busy.
    #[cfg(test)]
    pub(crate) fn readers(&self) -> &Readers {
        &self.0.readers
    }

    /// Finishes what the user asked for, gives up on downloads and stops all threads. Later calls
    /// get an error. Waits, and afterward nothing touches the directories of the account any more.
    pub(crate) fn close(&self) {
        self.0.stop();
        let mut threads = std::mem::take(&mut *lock(&self.0.threads));
        // It is the last one. Only the writer can put everything into one file when it closes the
        // database, and only if nobody else has it open.
        let writer = threads.pop();
        readers::join(threads);
        self.0.queue.close();
        readers::join(writer.into_iter().collect());
        self.0.tokio.block_on(self.0.working.ended());
    }

    fn write<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store) -> Result<(T, ChangeSet), StoreError> + Send + 'static,
    ) -> Reply<T> {
        let (answer, reply) = answer::reply();
        let work = Box::new(move |store: &mut Store| match work(store) {
            Ok((value, changes)) => {
                Done { changes: Some(changes), answer: Box::new(move || answer.give(Ok(value))) }
            }
            Err(error) => {
                let give = move || answer.give(Err(BackendError::from(error)));
                Done { changes: None, answer: Box::new(give) }
            }
        });
        write(&self.0.queue, work);
        reply
    }

    /// Runs it on the runtime, so that it goes on even if nobody waits for the answer, but not
    /// after closing.
    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, BackendError>> + Send + 'static,
    ) -> Reply<T> {
        let (answer, reply) = answer::reply();
        if let Some(shift) = self.0.working.begin() {
            self.0.tokio.spawn(async move {
                if let Some(result) = shift.until_over(work).await {
                    answer.give(result);
                }
            });
        }
        reply
    }

    /// Asks the dictionaries, which takes its time: the first question loads them.
    fn spell<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Speller) -> Result<T, BackendError> + Send + 'static,
    ) -> Reply<T> {
        let speller = self.0.speller.clone();
        let (answer, reply) = answer::reply();
        if let Some(shift) = self.0.working.begin() {
            self.0.tokio.spawn_blocking(move || {
                answer.give(work(&speller));
                drop(shift);
            });
        }
        reply
    }
}

impl Inner {
    fn stop(&self) {
        self.shared.close();
        self.working.stop();
        lock(&self.tasks).drain(..).for_each(|task| task.abort());
        self.readers.close();
    }
}

impl Drop for Inner {
    /// Does not wait: the threads finish what they have and end by themselves.
    fn drop(&mut self) {
        self.stop();
        self.queue.close();
    }
}

impl Backend for LocalBackend {
    fn catalog(&self) -> Arc<Catalog> {
        self.0.shared.catalog()
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        self.0.readers.ask(move |reader| reader.tasks(scope))
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.0.readers.ask(move |reader| reader.patch(scope, &ids))
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        self.0.readers.ask(|reader| reader.folder_counts())
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        let downloads = self.0.downloads.clone();
        self.0.readers.ask(move |reader| {
            let detail = reader.detail(task)?.ok_or(StoreError::NotFound)?;
            downloads.remember(&detail.attachments);
            Ok(detail)
        })
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.0.readers.ask(move |reader| reader.search(&query))
    }

    fn submit(&self, batch: EditBatch) -> Reply<Receipt> {
        self.write(move |store| store.submit(&batch, clock::now()))
    }

    fn undo(&self, token: UndoToken) -> Reply<Receipt> {
        self.write(move |store| store.undo(token, clock::now()))
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        self.0.readers.ask(|reader| reader.attention())
    }

    fn resolve(&self, edit: EditId, how: Resolution) -> Reply<()> {
        self.write(move |store| store.write(|tx| tx.resolve(edit, how)))
    }

    fn take_news(&self) -> Reply<Vec<News>> {
        // This is asked after every change, and there is hardly ever any.
        let has_news = self.0.readers.ask(|reader| reader.read(|view| view.has_news()));
        let this = self.clone();
        Box::pin(async move {
            match has_news.await? {
                true => this.write(|store| Ok((store.take_news()?, ChangeSet::default()))).await,
                false => Ok(Vec::new()),
            }
        })
    }

    fn set_viewing(&self, scope: Option<Scope>, task: Option<TaskId>) {
        if *self.0.shared.viewing().borrow() != task {
            // At once. The files of the new one are fetched when the engine has heard of it.
            self.0.shared.set_viewing(None);
        }
        self.command(Command::Tell(Input::Viewing(scope, task)));
    }

    fn sync_now(&self) {
        if self.0.shared.client().is_none() {
            self.0.token_wanted.notify_one();
        }
        self.command(Command::Tell(Input::SyncNow));
    }

    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()> {
        self.write(move |store| {
            store.write(|tx| {
                tx.save_local(SPACES_CHOSEN, "true")?;
                tx.set_synced(&spaces)
            })
        })
    }

    fn attachment_file(&self, attachment: AttachmentId) -> Reply<PathBuf> {
        self.0.downloads.get(attachment, Form::Whole)
    }

    fn attachment_progress(&self, attachment: AttachmentId) -> Receiver<DownloadProgress> {
        self.0.downloads.follow(attachment)
    }

    fn attachment_preview(&self, attachment: AttachmentId) -> Reply<PathBuf> {
        self.0.downloads.get(attachment, Form::Preview)
    }

    fn pictures(
        &self,
        task: TaskId,
        addresses: Vec<String>,
    ) -> Reply<Vec<Result<AttachmentId, BackendError>>> {
        let pictures = self.0.pictures.clone();
        self.spawn(async move { pictures.find(task, &addresses).await })
    }

    fn file_use(&self) -> Reply<FileUse> {
        let downloads = self.0.downloads.clone();
        self.spawn(async move { downloads.usage().await })
    }

    fn set_file_limit(&self, bytes: u64) -> Reply<FileUse> {
        let downloads = self.0.downloads.clone();
        // Both at once, so that the last of several calls counts, now and after a restart.
        downloads.set_limit(bytes);
        let saved = self.save_local(FILE_LIMIT.to_owned(), bytes.to_string());
        self.spawn(async move {
            saved.await?;
            downloads.trim().await?;
            downloads.usage().await
        })
    }

    fn forget_files(&self) -> Reply<FileUse> {
        let downloads = self.0.downloads.clone();
        // Otherwise the rest of what is being fetched ahead would come after it.
        self.0.shared.set_viewing(None);
        self.spawn(async move {
            downloads.clear().await?;
            downloads.usage().await
        })
    }

    fn keep_file(&self, name: String, bytes: Vec<u8>) -> Reply<PathBuf> {
        let inner = self.0.clone();
        let (answer, reply) = answer::reply();
        // Without it, the directory may be on its way out.
        if let Some(shift) = self.0.working.begin() {
            self.0.tokio.spawn_blocking(move || {
                let kept = inner.kept.keep(&name, &bytes);
                answer.give(kept.map_err(|error| BackendError::Storage(error.to_string())));
                drop(shift);
            });
        }
        reply
    }

    fn newer_version(&self, than: String) -> Reply<NewVersion> {
        let Some(releases) = self.0.releases.clone() else {
            return Box::pin(std::future::pending());
        };
        let (answer, reply) = answer::reply();
        if let Some(shift) = self.0.working.begin() {
            self.0.tokio.spawn(async move {
                let found = shift.until_over(async {
                    tokio::select! {
                        found = releases.newer(&than) => Some(found),
                        () = answer.is_unwanted() => None,
                    }
                });
                if let Some(found) = found.await.flatten() {
                    answer.give(found);
                }
            });
        }
        reply
    }

    fn misspelled(&self, text: String) -> Reply<Vec<Range<usize>>> {
        let catalog = self.catalog();
        self.spell(move |speller| Ok(speller.misspelled(&text, &catalog)))
    }

    fn corrections(&self, word: String) -> Reply<Vec<String>> {
        self.spell(move |speller| Ok(speller.corrections(&word)))
    }

    fn learn_word(&self, word: String) -> Reply<()> {
        self.spell(move |speller| {
            speller.learn(&word).map_err(|error| BackendError::Storage(error.to_string()))
        })
    }

    fn dictionaries(&self) -> Reply<Dictionaries> {
        self.spell(|speller| Ok(speller.dictionaries()))
    }

    fn snapshots(&self) -> Reply<Vec<Snapshot>> {
        self.0.snapshots.list()
    }

    fn take_snapshot(&self, label: String, by: TakenBy) -> Reply<Snapshot> {
        let snapshots = self.0.snapshots.clone();
        self.spawn(async move { snapshots.take(label, by).await })
    }

    fn delete_snapshot(&self, id: SnapshotId) -> Reply<()> {
        let snapshots = self.0.snapshots.clone();
        self.spawn(async move { snapshots.delete(id).await })
    }

    fn open_snapshot(&self, id: SnapshotId) -> Reply<Arc<dyn Backend>> {
        let snapshots = self.0.snapshots.clone();
        self.spawn(async move { snapshots.open(id).await })
    }

    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        self.0.readers.ask(move |reader| reader.unread(&tasks))
    }

    fn in_bin(&self, tasks: Vec<TaskId>, folders: Vec<FolderId>) -> Reply<InBin> {
        self.0.readers.ask(move |reader| reader.in_bin(&tasks, &folders))
    }

    fn was_synced(&self) -> Reply<bool> {
        self.0.readers.ask(|reader| reader.was_synced())
    }

    fn load_local(&self, key: String) -> Reply<Option<String>> {
        self.0.readers.ask(move |reader| reader.load_local(&key))
    }

    fn save_local(&self, key: String, value: String) -> Reply<()> {
        self.write(move |store| store.write(|tx| tx.save_local(&key, &value)))
    }

    fn sync_status(&self) -> SyncStatus {
        self.0.shared.status()
    }

    fn subscribe(&self) -> Receiver<Event> {
        self.0.shared.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_keyring_is_asked_less_and_less_often_and_a_locked_one_never() {
        let after = |why, silent| pause_after(&why, silent, Duration::from_secs(30));
        let seconds = [30, 60, 120, 240, 480, 960, 960];
        for (silent, seconds) in (0..).zip(seconds) {
            let pause = after(AccountError::KeyringSilent, silent);
            assert_eq!(pause, Some(Duration::from_secs(seconds)));
        }
        assert_eq!(after(AccountError::KeyringSilent, u32::MAX), Some(Duration::from_secs(960)));
        assert_eq!(after(AccountError::NoKeyring, 9), Some(Duration::from_secs(30)));
        for final_one in [AccountError::KeyringLocked, AccountError::TokenMissing] {
            assert_eq!(after(final_one, 0), None);
        }
    }
}
