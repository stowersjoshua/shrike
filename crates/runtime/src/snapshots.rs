//! Copies of the database, each in a directory of its own next to it, so that signing out removes
//! them like everything else. What may be done with them is decided in
//! `docs/adr/2026-12-24-snapshots-are-read-never-put-back.md`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::{fs, io};

use jiff::Timestamp;
use model::{
    Backend, BackendError, Catalog, FolderCounts, Look, Past, Reply, Scope, SearchHit, SearchQuery,
    Snapshot, SnapshotId, TakenBy, TaskDetail, TaskId, TaskPatch, TaskSet, note_opened,
    superfluous_snapshots,
};
use serde::{Deserialize, Serialize};
use store::{Reader, Store, StoreError};
use tokio::runtime::Handle;

use crate::readers::Readers;
use crate::working::Working;
use crate::{answer, clock, disk};

const ABOUT: &str = "about.json";
/// Ends the name of a directory that is being filled or deleted.
const UNFINISHED: &str = "new";
/// In bytes. This much stays free on the disk, so that work can go on.
const RESERVE: u64 = 100_000_000;

/// What is written beside a copy.
#[derive(Debug, Serialize, Deserialize)]
struct About {
    label: String,
    taken: Timestamp,
    by: TakenBy,
    /// See [`Reader::origin`].
    origin: Option<String>,
}

pub(crate) struct Snapshots {
    dir: PathBuf,
    readers: Readers,
    working: Arc<Working>,
    tokio: Handle,
    /// Taking, opening and deleting happen one after the other.
    turn: tokio::sync::Mutex<()>,
    /// The one that was used last. Opening reads all of it.
    open: Mutex<Option<(SnapshotId, Arc<dyn Backend>)>>,
    /// Those that were used, latest first.
    used: Mutex<Vec<SnapshotId>>,
}

impl fmt::Debug for Snapshots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshots").finish_non_exhaustive()
    }
}

impl Snapshots {
    /// Removes what an interrupted run has left. Waits for the disk.
    pub(crate) fn new(dir: PathBuf, readers: Readers, working: Arc<Working>) -> Self {
        for (path, id) in entries(&dir).unwrap_or_default() {
            if id.is_none()
                && path.extension().is_some_and(|ending| ending == UNFINISHED)
                && let Err(error) = disk::remove_dir(&path)
            {
                tracing::warn!(%error, "an unfinished snapshot could not be removed");
            }
        }
        Self {
            dir,
            readers,
            working,
            tokio: Handle::current(),
            turn: tokio::sync::Mutex::default(),
            open: Mutex::default(),
            used: Mutex::default(),
        }
    }

    /// Latest first.
    pub(crate) fn list(&self) -> Reply<Vec<Snapshot>> {
        let dir = self.dir.clone();
        self.readers.ask(move |reader| Ok(list(&dir, reader.origin()?.as_deref())?))
    }

    pub(crate) async fn take(&self, label: String, by: TakenBy) -> Result<Snapshot, BackendError> {
        let _turn = self.turn.lock().await;
        let dir = self.dir.clone();
        let taken = clock::now();
        let used = self.used().clone();
        let (snapshot, too_many) = self
            .readers
            .ask(move |reader| {
                let origin = reader.origin()?;
                let mut all = list(&dir, origin.as_deref())?;
                let last = entries(&dir)?.into_iter().filter_map(|(_, id)| id).max();
                let now = SnapshotId(taken.as_millisecond());
                // Later ones have larger numbers, also after the clock was set back.
                let id = last.map_or(now, |last| now.max(SnapshotId(last.0 + 1)));
                let about = About { label, taken, by, origin };
                let snapshot = make(&dir, id, about, reader)?;
                all.push(snapshot.clone());
                Ok((snapshot, superfluous_snapshots(&all, &used)))
            })
            .await?;
        for id in too_many {
            // The new one is there, and the old one gets its next chance with the next.
            if let Err(error) = self.remove(id) {
                tracing::warn!(%error, "an old snapshot could not be deleted");
            }
        }
        Ok(snapshot)
    }

    pub(crate) async fn delete(&self, id: SnapshotId) -> Result<(), BackendError> {
        let _turn = self.turn.lock().await;
        self.remove(id).map_err(|error| BackendError::Storage(error.to_string()))
    }

    /// The caller has the turn.
    fn remove(&self, id: SnapshotId) -> io::Result<()> {
        self.opened().take_if(|(open, _)| *open == id);
        let (path, leaving) = (self.dir.join(id.0.to_string()), unfinished(&self.dir, id));
        // At once, so that an interruption leaves no half of one.
        match fs::rename(path, &leaving) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        }
        disk::remove_dir(&leaving)
    }

    pub(crate) async fn open(&self, id: SnapshotId) -> Result<Arc<dyn Backend>, BackendError> {
        let _turn = self.turn.lock().await;
        if let Some((_, backend)) = self.opened().as_ref().filter(|(open, _)| *open == id) {
            note_opened(&mut self.used(), id);
            return Ok(backend.clone());
        }
        let known = self.list().await?;
        let known = known.into_iter().find(|one| one.id == id).ok_or(BackendError::NotFound)?;
        let dir = self.dir.join(id.0.to_string());
        let shift = self.working.begin().ok_or_else(answer::gone)?;
        let opening = self.tokio.spawn_blocking(move || {
            let _shift = shift;
            let reader = Reader::open_copy(&dir)?;
            let catalog = reader.catalog()?;
            Ok::<_, StoreError>((reader, catalog))
        });
        let opened = opening.await.map_err(|_| answer::gone())?;
        let (reader, catalog) = opened.map_err(|error| useless(&error))?;
        let open = Open {
            reader: Arc::new(Mutex::new(reader)),
            catalog,
            working: self.working.clone(),
            tokio: self.tokio.clone(),
        };
        let backend: Arc<dyn Backend> = Arc::new(Past::new(open, known.taken));
        *self.opened() = Some((id, backend.clone()));
        note_opened(&mut self.used(), id);
        Ok(backend)
    }

    fn used(&self) -> MutexGuard<'_, Vec<SnapshotId>> {
        self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn opened(&self) -> MutexGuard<'_, Option<(SnapshotId, Arc<dyn Backend>)>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The current data is a different file, and it was not even looked at.
fn useless(error: &StoreError) -> BackendError {
    tracing::warn!(%error, "a snapshot cannot be read");
    BackendError::Invalid(match error {
        StoreError::TooNew { .. } => {
            "This snapshot was made by a newer version of Shrike. Update Shrike to use it."
                .to_owned()
        }
        StoreError::Damaged(_) => "This snapshot is damaged and cannot be used. The current data \
                                   is not affected. Use another snapshot, and delete this one."
            .to_owned(),
        error => format!("This snapshot cannot be read. The current data is not affected: {error}"),
    })
}

fn unfinished(dir: &Path, id: SnapshotId) -> PathBuf {
    dir.join(format!("{}.{UNFINISHED}", id.0))
}

/// What is in the directory. `None` for what is no complete snapshot.
fn entries(dir: &Path) -> io::Result<Vec<(PathBuf, Option<SnapshotId>)>> {
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    };
    entries
        .map(|entry| {
            let entry = entry?;
            let id = entry.file_name().to_str().and_then(|name| name.parse().ok());
            Ok((entry.path(), id.map(SnapshotId)))
        })
        .collect()
}

fn list(dir: &Path, origin: Option<&str>) -> io::Result<Vec<Snapshot>> {
    let mut found = Vec::new();
    for (path, id) in entries(dir)? {
        let Some(id) = id else { continue };
        let about = fs::read(path.join(ABOUT)).ok();
        let about = about.and_then(|text| serde_json::from_slice::<About>(&text).ok());
        // The copy may still be good, and only the user may throw it away.
        let about = about.unwrap_or_else(|| About {
            label: String::new(),
            taken: Timestamp::from_millisecond(id.0).unwrap_or_default(),
            by: TakenBy::User,
            origin: None,
        });
        // The numbers in a copy of another database name other things.
        if about.origin.is_some() && about.origin.as_deref() != origin {
            continue;
        }
        let [database, ..] = Store::files(&path);
        found.push(Snapshot {
            id,
            taken: about.taken,
            by: about.by,
            label: about.label,
            bytes: fs::metadata(database).map_or(0, |about| about.len()),
        });
    }
    found.sort_unstable_by_key(|one| std::cmp::Reverse(one.id));
    Ok(found)
}

/// Refuses before anything is written, because the data that is in use needs the disk as well.
fn check_room(dir: &Path, needed: u64) -> Result<(), StoreError> {
    let disk = rustix::fs::statvfs(dir).map_err(io::Error::from)?;
    let free = disk.f_bavail.saturating_mul(disk.f_frsize);
    if free < needed.saturating_add(RESERVE) {
        let mega = |bytes: u64| bytes.div_ceil(1_000_000);
        return Err(StoreError::Invalid(format!(
            "There is not enough space on the disk for a snapshot. It needs {} MB, and {} MB are \
             free. Delete something, such as older snapshots in the preferences, under Agents.",
            mega(needed.saturating_add(RESERVE)),
            mega(free)
        )));
    }
    Ok(())
}

/// Either all of it is there afterward or nothing.
fn make(dir: &Path, id: SnapshotId, about: About, reader: &Reader) -> Result<Snapshot, StoreError> {
    disk::private_dir(dir)?;
    let place = unfinished(dir, id);
    let fill = || -> Result<u64, StoreError> {
        check_room(dir, reader.bytes()?)?;
        reader.copy_to(&place)?;
        disk::write_new(&place.join(ABOUT), &serde_json::to_vec(&about)?)?;
        let [database, ..] = Store::files(&place);
        let bytes = fs::metadata(database)?.len();
        fs::rename(&place, dir.join(id.0.to_string()))?;
        disk::sync_dir(Some(dir))?;
        Ok(bytes)
    };
    match fill() {
        Ok(bytes) => {
            let About { label, taken, by, .. } = about;
            Ok(Snapshot { id, taken, by, label, bytes })
        }
        Err(error) => {
            // The disk may be full because of it.
            let _ = disk::remove_dir(&place);
            Err(error)
        }
    }
}

/// A copy that is being read.
struct Open {
    reader: Arc<Mutex<Reader>>,
    catalog: Arc<Catalog>,
    working: Arc<Working>,
    tokio: Handle,
}

impl Open {
    fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Reader) -> Result<T, StoreError> + Send + 'static,
    ) -> Reply<T> {
        let (answer, reply) = answer::reply();
        if let Some(shift) = self.working.begin() {
            let reader = self.reader.clone();
            self.tokio.spawn_blocking(move || {
                // It only reads, so nothing is half done after a panic.
                let reader = reader.lock().unwrap_or_else(PoisonError::into_inner);
                let result = work(&reader);
                drop(reader);
                answer.give(result.map_err(|error| match error {
                    StoreError::NotFound | StoreError::Invalid(_) => error.into(),
                    error => useless(&error),
                }));
                drop(shift);
            });
        }
        reply
    }
}

impl Look for Open {
    fn catalog(&self) -> Arc<Catalog> {
        self.catalog.clone()
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        self.ask(move |reader| reader.tasks(scope))
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.ask(move |reader| reader.patch(scope, &ids))
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        self.ask(|reader| reader.folder_counts())
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        self.ask(move |reader| reader.detail(task)?.ok_or(StoreError::NotFound))
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.ask(move |reader| reader.search(&query))
    }

    fn unread(&self, tasks: Vec<TaskId>) -> Reply<Vec<TaskId>> {
        self.ask(move |reader| reader.unread(&tasks))
    }
}
