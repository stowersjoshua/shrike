//! Files of attachments: downloaded ones, which can go at any time, and pasted ones, which stay
//! until Wrike has them.
//!
//! The rules are in `docs/adr/2026-12-22-files-stay-while-they-are-used.md`.

mod ahead;
mod pace;
mod pasted;
mod pictures;
mod shelf;

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use api::request::PreviewSize;
use api::{Client, Id, NetError, Reply, Request};
use async_channel::{Receiver, Sender};
use model::{Attachment, AttachmentId, BackendError, DownloadProgress, Edit, FileUse};
use store::{Entity, StoreError};
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;

use crate::readers::Readers;
use crate::shared::Shared;
use crate::working::Working;
use crate::{answer, disk};
use pace::Pace;
use shelf::Shelf;

#[cfg(test)]
pub(crate) use ahead::LOOKED;
pub(crate) use ahead::{Keeper, fetch_ahead};
pub(crate) use pasted::Kept;
pub(crate) use pictures::Pictures;

fn storage(error: impl std::fmt::Display) -> BackendError {
    BackendError::Storage(error.to_string())
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Form {
    Whole,
    Preview,
}

/// Where the content of an attachment is.
enum Source {
    Here(PathBuf),
    Remote(Id),
}

type Outcome = Result<PathBuf, BackendError>;

/// Copies of what Wrike has.
///
/// Whoever wants a file that is on its way waits for it instead of asking again. When nobody waits
/// any more, the download is given up. It is made in a directory of its own and moved when it is
/// complete.
pub(crate) struct Downloads {
    shelf: Shelf,
    /// In bytes.
    limit: AtomicU64,
    /// Names and sizes from the details that views asked for.
    known: Mutex<HashMap<AttachmentId, (String, Option<u64>)>>,
    running: Mutex<HashMap<(AttachmentId, Form), Running>>,
    /// Something that the user asked for may be done.
    ended: Notify,
    pace: Mutex<Pace>,
    /// Counts the downloads.
    next: AtomicU64,
    readers: Readers,
    shared: Arc<Shared>,
    working: Arc<Working>,
    tokio: Handle,
}

struct Running {
    waiting: Weak<Waiting>,
    state: Arc<State>,
}

impl Running {
    fn is_wanted(&self) -> bool {
        self.waiting.strong_count() > 0 && self.state.is_wanted()
    }
}

/// Everybody who waits for a file has a clone. The last one that is dropped gives it up.
pub(crate) struct Waiting {
    outcome: watch::Receiver<Option<Outcome>>,
    work: AbortHandle,
    state: Arc<State>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.work.abort();
    }
}

impl Waiting {
    async fn outcome(&self) -> Outcome {
        let mut outcome = self.outcome.clone();
        let given = outcome.wait_for(Option::is_some).await.ok().and_then(|given| given.clone());
        given.unwrap_or_else(|| Err(answer::gone()))
    }
}

/// What others see of a download.
#[derive(Default)]
struct State {
    /// Whether the user asked for it. Changes only while [`Downloads::running`] is locked.
    wanted: AtomicBool,
    told: Mutex<Told>,
}

#[derive(Default)]
struct Told {
    now: Option<DownloadProgress>,
    listeners: Vec<Sender<DownloadProgress>>,
    is_over: bool,
}

impl State {
    fn is_wanted(&self) -> bool {
        self.wanted.load(Ordering::Relaxed)
    }

    fn tell(&self, now: DownloadProgress) {
        let mut told = lock(&self.told);
        if told.now != Some(now) {
            told.now = Some(now);
            told.listeners.retain(|listener| listener.force_send(now).is_ok());
        }
    }

    fn follow(&self) -> Receiver<DownloadProgress> {
        let (sender, receiver) = async_channel::bounded(1);
        let mut told = lock(&self.told);
        if !told.is_over {
            if let Some(now) = told.now {
                let _ = sender.try_send(now);
            }
            told.listeners.push(sender);
        }
        receiver
    }
}

/// Tidies up after a download, however it ended.
struct Ending {
    downloads: Arc<Downloads>,
    state: Arc<State>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        let is_other = |running: &Running| !Arc::ptr_eq(&running.state, &self.state);
        lock(&self.downloads.running).retain(|_, running| is_other(running));
        let listeners = {
            let mut told = lock(&self.state.told);
            told.is_over = true;
            std::mem::take(&mut told.listeners)
        };
        drop(listeners);
        self.downloads.ended.notify_one();
    }
}

/// The directory of a download that is not complete. Goes with everything in it, also when the
/// download is given up.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Err(error) = disk::remove_dir(&self.0) {
            tracing::warn!(kind = ?error.kind(), "the rest of a download could not be deleted");
        }
    }
}

impl Downloads {
    /// Waits for the disk, to delete what a crash left of downloads.
    pub(crate) fn new(
        dir: PathBuf,
        limit: u64,
        readers: Readers,
        shared: Arc<Shared>,
        working: Arc<Working>,
    ) -> Self {
        let shelf = Shelf::new(dir);
        drop(Unfinished(shelf.unfinished()));
        Self {
            shelf,
            limit: AtomicU64::new(limit),
            known: Mutex::default(),
            running: Mutex::default(),
            ended: Notify::new(),
            pace: Mutex::new(Pace::new(Instant::now())),
            next: AtomicU64::new(0),
            readers,
            shared,
            working,
            tokio: Handle::current(),
        }
    }

    pub(crate) fn remember(&self, attachments: &[Attachment]) {
        let mut known = lock(&self.known);
        known.extend(attachments.iter().map(|file| (file.id, (file.name.clone(), file.size))));
    }

    /// The path of the file for somebody who opens it. The work begins now.
    pub(crate) fn get(self: &Arc<Self>, id: AttachmentId, form: Form) -> model::Reply<PathBuf> {
        let waiting = self.want(id, form, true);
        Box::pin(async move {
            match waiting {
                Some(waiting) => waiting.outcome().await,
                None => Err(answer::gone()),
            }
        })
    }

    /// How far it is, for whoever waits for the whole file.
    pub(crate) fn follow(&self, id: AttachmentId) -> Receiver<DownloadProgress> {
        match lock(&self.running).get(&(id, Form::Whole)) {
            Some(running) if running.waiting.strong_count() > 0 => running.state.follow(),
            _ => async_channel::bounded(1).1,
        }
    }

    /// Joins those who wait for the file, or begins to look for it. `None` after closing.
    fn want(
        self: &Arc<Self>,
        id: AttachmentId,
        form: Form,
        is_wanted: bool,
    ) -> Option<Arc<Waiting>> {
        let mut running = lock(&self.running);
        if let Some(waiting) = running.get(&(id, form)).and_then(|one| one.waiting.upgrade()) {
            waiting.state.wanted.fetch_or(is_wanted, Ordering::Relaxed);
            return Some(waiting);
        }
        let shift = self.working.begin()?;
        let state = Arc::new(State { wanted: AtomicBool::new(is_wanted), ..State::default() });
        let ending = Ending { downloads: self.clone(), state: state.clone() };
        let (outcome, given) = watch::channel(None);
        let source = self.source(id);
        let work = self.tokio.spawn(async move {
            let ending = ending;
            let (this, state) = (&ending.downloads, &ending.state);
            let found = shift.until_over(this.find_or_load(id, form, source, state)).await;
            if let Some(found) = found {
                outcome.send_replace(Some(found));
            }
        });
        let work = work.abort_handle();
        let waiting = Arc::new(Waiting { outcome: given, work, state: state.clone() });
        // Still under the lock, which the work needs to end.
        running.insert((id, form), Running { waiting: Arc::downgrade(&waiting), state });
        Some(waiting)
    }

    fn source(&self, id: AttachmentId) -> model::Reply<Source> {
        self.readers.ask(move |reader| {
            reader.read(|view| {
                if let Some(remote) = view.remote_id(Entity::Attachment(id))? {
                    return Ok(Source::Remote(remote));
                }
                let here = view.uploads()?.into_iter().find_map(|intent| match intent.edit {
                    Edit::AddAttachment { path, .. } if intent.entity == Entity::Attachment(id) => {
                        Some(path)
                    }
                    _ => None,
                });
                // Not in Wrike yet, so the file it is made from is the only one.
                here.filter(|path| path.exists()).map(Source::Here).ok_or(StoreError::NotFound)
            })
        })
    }

    async fn find_or_load(
        self: &Arc<Self>,
        id: AttachmentId,
        form: Form,
        source: model::Reply<Source>,
        state: &Arc<State>,
    ) -> Outcome {
        let remote = match source.await? {
            Source::Here(path) => return Ok(path),
            Source::Remote(remote) => remote,
        };
        let mut is_new = false;
        loop {
            let is_wanted = state.is_wanted();
            let Some(path) = self.shelf.hand_out(&remote, form, is_wanted) else {
                self.load(id, form, &remote, state).await?;
                is_new = true;
                continue;
            };
            // If somebody opened it meanwhile, it has to be handed out to them as well.
            if self.is_done((id, form), state, is_wanted) {
                if is_new {
                    self.trim_later();
                }
                return Ok(path);
            }
        }
    }

    /// Lets nobody join any more, unless the user has done so since `was_wanted` was read.
    fn is_done(&self, what: (AttachmentId, Form), state: &State, was_wanted: bool) -> bool {
        let mut running = lock(&self.running);
        let is_done = state.is_wanted() == was_wanted;
        if is_done {
            running.remove(&what);
        }
        is_done
    }

    async fn load(
        &self,
        id: AttachmentId,
        form: Form,
        remote: &Id,
        state: &State,
    ) -> Result<(), BackendError> {
        let client = self.shared.client().ok_or(BackendError::Offline)?;
        let known = lock(&self.known).get(&id).cloned();
        let (name, size) = match (form, known) {
            (Form::Preview, _) => ("preview".to_owned(), None),
            (Form::Whole, Some(known)) => known,
            (Form::Whole, None) => {
                lock(&self.pace).spend(Instant::now());
                ask_name(&client, remote).await?
            }
        };
        state.tell(DownloadProgress { done: 0, total: size });
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let unfinished = Unfinished(self.shelf.unfinished().join(number.to_string()));
        disk::private_dir(&unfinished.0).map_err(storage)?;
        let made = unfinished.0.join(model::safe_file_name(&name));
        let (id, save_to) = (remote.clone(), made.clone());
        let request = match form {
            Form::Whole => Request::DownloadAttachment { id, save_to },
            Form::Preview => Request::DownloadPreview { id, size: PreviewSize::W400, save_to },
        };
        let tell = |now: api::Progress| {
            state.tell(DownloadProgress { done: now.done, total: now.total.or(size) });
        };
        lock(&self.pace).spend(Instant::now());
        if let Err(error) = client.send_and_tell(&request, &tell).await {
            if let NetError::Status { code: 429, retry_after, .. } = &error {
                lock(&self.pace).pause(Instant::now(), *retry_after);
            }
            return Err(explain(&error));
        }
        self.shelf.keep(&made, remote, form).map_err(storage)
    }

    /// Whether something is on its way that the user asked for.
    fn is_wanted(&self) -> bool {
        lock(&self.running).values().any(Running::is_wanted)
    }

    fn limit(&self) -> u64 {
        self.limit.load(Ordering::Relaxed)
    }

    /// Counts at once. [`Self::trim`] deletes what is too much then.
    pub(crate) fn set_limit(&self, bytes: u64) {
        self.limit.store(bytes, Ordering::Relaxed);
    }

    pub(crate) async fn usage(self: &Arc<Self>) -> Result<FileUse, BackendError> {
        let (files, bytes) = self.on_disk(|this| this.shelf.usage()).await?;
        Ok(FileUse { files, bytes, limit: self.limit() })
    }

    /// Deletes what is too much.
    pub(crate) async fn trim(self: &Arc<Self>) -> Result<(), BackendError> {
        self.on_disk(|this| this.shelf.trim(this.limit())).await
    }

    pub(crate) async fn clear(self: &Arc<Self>) -> Result<(), BackendError> {
        self.on_disk(|this| this.shelf.clear()).await
    }

    fn trim_later(self: &Arc<Self>) {
        let this = self.clone();
        self.tokio.spawn(async move {
            if this.trim().await.is_err() {
                tracing::warn!("the cache of files could not be trimmed");
            }
        });
    }

    /// Runs it where waiting for the disk holds up nobody. Until it is done, nobody removes the
    /// directory.
    async fn on_disk<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&Self) -> io::Result<T> + Send + 'static,
    ) -> Result<T, BackendError> {
        let (this, shift) = (self.clone(), self.working.begin().ok_or_else(answer::gone)?);
        let work = self.tokio.spawn_blocking(move || {
            let result = work(&this);
            drop(shift);
            result
        });
        work.await.map_err(storage)?.map_err(storage)
    }
}

/// For a file whose task was not opened since the start.
async fn ask_name(client: &Client, remote: &Id) -> Result<(String, Option<u64>), BackendError> {
    let request = Request::GetAttachments { ids: vec![remote.clone()], versions: true };
    match client.send(&request).await {
        Ok(Reply::Attachments(files)) => {
            let file = files.into_iter().next();
            let size = file.as_ref().and_then(|file| u64::try_from(file.size?).ok());
            let name = file.and_then(|file| file.name);
            Ok((name.unwrap_or_else(|| "Attachment".to_owned()), size))
        }
        Ok(_) => Err(BackendError::NotFound),
        Err(error) => Err(explain(&error)),
    }
}

fn explain(error: &NetError) -> BackendError {
    let invalid = |text: &str| BackendError::Invalid(text.to_owned());
    match error {
        NetError::Ambiguous { reason } if reason.contains("could not be saved") => {
            BackendError::Storage(reason.clone())
        }
        NetError::NotSent { .. } | NetError::Ambiguous { .. } => BackendError::Offline,
        NetError::Status { code: 401, .. } => {
            invalid("Wrike no longer accepts the token. Sign in again to open files.")
        }
        NetError::Status { code: 403 | 404, .. } => BackendError::NotFound,
        NetError::Status { code: 429 | 500.., .. } => {
            invalid("Wrike cannot deliver the file right now. Wait a minute and try again.")
        }
        NetError::Status { .. } | NetError::Invalid { .. } => {
            invalid("Wrike does not hand out this file. Open the task in Wrike to see it.")
        }
    }
}
