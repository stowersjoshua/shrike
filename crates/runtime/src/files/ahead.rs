//! What happens to files without anybody asking: those of the open task are fetched ahead, and
//! those that nobody uses go.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use api::Id;
use async_channel::Receiver;
use jiff::Timestamp;
use model::{Attachment, AttachmentId, BackendError, Event, SyncPhase, TaskId};
use store::{Entity, StoreError};
use tokio::sync::watch;

use super::{Downloads, Form, lock, shelf, storage};
use crate::clock;
use crate::writer::Notes;

/// The largest file that is fetched ahead, in bytes.
const SMALL: u64 = 2_000_000;
/// The most for one task, in bytes, with what is here already.
const MOST_FOR_ONE_TASK: u64 = 20_000_000;

/// When the last look for files was whose time is over.
pub(crate) const LOOKED: &str = "runtime/files-looked";

pub(super) struct Listed {
    pub(super) file: Attachment,
    pub(super) remote: Id,
}

impl Downloads {
    /// The files of a task that Wrike knows.
    pub(super) async fn listed(&self, task: TaskId) -> Result<Vec<Listed>, BackendError> {
        let listed = self.readers.ask(move |reader| {
            reader.read(|view| {
                let files = view.detail(task)?.map(|detail| detail.attachments);
                let with_id = |file: Attachment| {
                    let remote = view.remote_id(Entity::Attachment(file.id))?;
                    Ok(remote.map(|remote| Listed { file, remote }))
                };
                let listed = files.into_iter().flatten().map(with_id);
                listed.filter_map(Result::transpose).collect::<Result<Vec<_>, StoreError>>()
            })
        });
        listed.await
    }

    /// Notes that a task is open, so that its files stay.
    async fn task_is_open(self: &Arc<Self>, task: TaskId) -> Result<(), BackendError> {
        let files: Vec<_> = self.listed(task).await?.into_iter().map(|one| one.remote).collect();
        self.on_disk(move |this| {
            this.shelf.task_is_open(&files);
            Ok(())
        })
        .await
    }

    /// The next file of the task to fetch, if any.
    async fn choose(
        self: &Arc<Self>,
        task: TaskId,
        tried: &HashSet<AttachmentId>,
    ) -> Result<Option<AttachmentId>, BackendError> {
        let mut listed = self.listed(task).await?;
        // One that another service keeps has no size. Some may have one all the same.
        listed.retain(|Listed { file, remote }| {
            file.size.is_some_and(|size| size <= SMALL) && !self.shared.is_elsewhere(remote)
        });
        listed.sort_by_key(|Listed { file, .. }| (file.size, file.id));
        let mut total = 0;
        listed.retain(|Listed { file, .. }| {
            total += file.size.unwrap_or(0);
            total <= MOST_FOR_ONE_TASK
        });
        if listed.iter().all(|Listed { file, .. }| tried.contains(&file.id)) {
            return Ok(None);
        }
        self.remember(&listed.iter().map(|one| one.file.clone()).collect::<Vec<_>>());
        let tried = tried.clone();
        self.on_disk(move |this| {
            // What does not fit next to the files that somebody opened would be the first to go.
            let mut room = this.limit().saturating_sub(this.shelf.opened_bytes()?);
            for Listed { file, remote } in listed {
                if this.shelf.is_opened(&remote) {
                    continue;
                }
                let Some(left) = room.checked_sub(file.size.unwrap_or(0)) else { break };
                room = left;
                if !tried.contains(&file.id) && !this.shelf.has(&remote) {
                    return Ok(Some(file.id));
                }
            }
            Ok(None)
        })
        .await
    }

    /// Whether nobody else needs the line, and it costs nothing.
    fn is_free(
        &self,
        syncing: &watch::Receiver<bool>,
        metered: &watch::Receiver<Option<bool>>,
    ) -> bool {
        self.shared.client().is_some()
            && self.shared.status().phase == SyncPhase::Idle
            && !*syncing.borrow()
            // Until NetworkManager has been asked, nobody knows.
            && *metered.borrow() == Some(false)
            && !self.is_wanted()
    }

    /// Fetches the small files of a task, one after another. Goes on until it is dropped, because
    /// more can be added.
    async fn fetch_for(self: &Arc<Self>, task: TaskId) {
        // Before looking, so that nothing is missed.
        let events = self.shared.subscribe();
        let (mut syncing, mut metered) = (self.shared.syncing(), self.shared.metered());
        // Each is tried once while the task is open, whatever became of it. Otherwise one that
        // cannot be had, or that the limit takes away again, would be fetched over and over.
        let mut tried = HashSet::new();
        // If that fails, they go sooner.
        let _ = self.task_is_open(task).await;
        loop {
            // What they tell is seen below.
            while events.try_recv().is_ok() {}
            if self.is_free(&syncing, &metered)
                && let Ok(Some(next)) = self.choose(task, &tried).await
            {
                let wait = lock(&self.pace).wait(Instant::now());
                if let Some(wait) = wait {
                    tokio::time::sleep(wait).await;
                } else if let Some(waiting) = self.want(next, Form::Whole, false) {
                    tried.insert(next);
                    if waiting.outcome().await.is_err() {
                        tracing::debug!("a file could not be fetched ahead");
                    }
                }
                continue;
            }
            tokio::select! {
                Ok(()) = syncing.changed() => {}
                Ok(()) = metered.changed() => {}
                () = self.ended.notified() => {}
                () = news_about(&events, task) => {}
            }
        }
    }
}

async fn news_about(events: &Receiver<Event>, task: TaskId) {
    loop {
        match events.recv().await {
            Ok(Event::Changed(changes)) if changes.reset || changes.tasks.contains(&task) => return,
            Ok(Event::Sync(_)) => return,
            Ok(_) => {}
            Err(_) => std::future::pending().await,
        }
    }
}

/// Fetches files for whichever task is open. Closing it, or opening another one, stops that.
pub(crate) async fn fetch_ahead(downloads: Arc<Downloads>) {
    let mut viewing = downloads.shared.viewing();
    loop {
        let task = *viewing.borrow_and_update();
        let work = async {
            match task {
                Some(task) => downloads.fetch_for(task).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = viewing.changed() => if changed.is_err() { return },
            () = work => {}
        }
    }
}

/// Deletes the files whose time is over.
pub(crate) struct Keeper {
    pub downloads: Arc<Downloads>,
    /// How often to see whether a day has passed. The timer stands still while the computer
    /// sleeps, so it cannot wait for a whole day.
    pub glance: Duration,
    /// Knows when the last look was.
    pub notes: Notes,
}

impl Keeper {
    /// At once, and then every day.
    pub(crate) async fn run(self) {
        let mut is_start = true;
        loop {
            if let Err(error) = self.look(is_start).await {
                tracing::warn!(%error, "old files could not be deleted");
            }
            is_start = false;
            tokio::time::sleep(self.glance).await;
        }
    }

    async fn look(&self, is_start: bool) -> Result<(), BackendError> {
        let this = &self.downloads;
        let last = self.notes.load(LOOKED).await?;
        let last = last.and_then(|text| text.parse::<Timestamp>().ok());
        let last = last.and_then(|last| SystemTime::try_from(last).ok());
        let time = clock::now();
        let now = SystemTime::try_from(time).map_err(storage)?;
        let is_due = shelf::is_due(now, last);
        if !is_due && !is_start {
            return Ok(());
        }
        let open = *this.shared.viewing().borrow();
        if let Some(task) = open {
            this.task_is_open(task).await?;
        }
        this.on_disk(move |this| {
            this.shelf.expire(now, last)?;
            this.shelf.trim(this.limit())
        })
        .await?;
        if is_due { self.notes.save(LOOKED, time.to_string()).await } else { Ok(()) }
    }
}
