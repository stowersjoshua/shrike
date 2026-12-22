//! Files of attachments: downloaded ones, which can go at any time, and pasted ones, which stay
//! until Wrike has them.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, FileTimes, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use api::request::PreviewSize;
use api::{Client, Id, NetError, Reply, Request};
use model::{Attachment, AttachmentId, BackendError, safe_file_name};

use crate::disk;

/// A pasted file that no edit names is deleted after this time. Until then, undoing and redoing
/// can still bring its edit back.
const FORGOTTEN: Duration = Duration::from_secs(7 * 24 * 3600);

fn storage(error: impl std::fmt::Display) -> BackendError {
    BackendError::Storage(error.to_string())
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Form {
    Whole,
    Preview,
}

/// Copies of what Wrike has. Each is in a directory named after its id in Wrike, because names
/// repeat, and ids on this computer start again when the database is lost.
#[derive(Debug)]
pub(crate) struct Downloads {
    dir: PathBuf,
    /// In bytes.
    limit: u64,
    /// Names from the details that views asked for.
    names: Mutex<HashMap<AttachmentId, String>>,
    /// Whoever wants a file that is being downloaded waits for it instead of asking again.
    running: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}

impl Downloads {
    pub(crate) fn new(dir: PathBuf, limit: u64) -> Self {
        Self { dir, limit, names: Mutex::default(), running: Mutex::default() }
    }

    pub(crate) fn remember(&self, attachments: &[Attachment]) {
        let mut names = lock(&self.names);
        names.extend(attachments.iter().map(|file| (file.id, file.name.clone())));
    }

    pub(crate) async fn get(
        self: &Arc<Self>,
        client: Option<Client>,
        id: AttachmentId,
        remote: Id,
        form: Form,
    ) -> Result<PathBuf, BackendError> {
        let kind = match form {
            Form::Whole => "files",
            Form::Preview => "previews",
        };
        let place = self.dir.join(kind).join(safe_file_name(remote.as_str()));
        let turn = lock(&self.running).entry(place.clone()).or_default().clone();
        let result = {
            let _turn = turn.lock().await;
            self.find_or_load(client, id, remote, form, &place).await
        };
        drop(turn);
        lock(&self.running).retain(|_, turn| Arc::strong_count(turn) > 1);
        result
    }

    async fn find_or_load(
        self: &Arc<Self>,
        client: Option<Client>,
        id: AttachmentId,
        remote: Id,
        form: Form,
        place: &Path,
    ) -> Result<PathBuf, BackendError> {
        if let Some(path) = find(place) {
            touch(&path);
            return Ok(path);
        }
        let client = client.ok_or(BackendError::Offline)?;
        let known = lock(&self.names).get(&id).cloned();
        let name = match (form, known) {
            (Form::Preview, _) => "preview".to_owned(),
            (Form::Whole, Some(name)) => name,
            (Form::Whole, None) => ask_name(&client, &remote).await?,
        };
        disk::private_dir(place).map_err(storage)?;
        let path = place.join(safe_file_name(&name));
        let save_to = path.clone();
        let request = match form {
            Form::Whole => Request::DownloadAttachment { id: remote, save_to },
            Form::Preview => {
                Request::DownloadPreview { id: remote, size: PreviewSize::W400, save_to }
            }
        };
        if let Err(error) = client.send(&request).await {
            // Only if it is empty.
            let _ = fs::remove_dir(place);
            return Err(explain(&error));
        }
        // Changes to the copy would be lost, so programs should offer to save elsewhere.
        fs::set_permissions(&path, Permissions::from_mode(0o400)).map_err(storage)?;
        self.trim_later();
        Ok(path)
    }

    /// Deletes what was not used for longest, if there is too much.
    pub(crate) fn trim_later(self: &Arc<Self>) {
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = this.trim() {
                tracing::warn!(kind = ?error.kind(), "the cache of files could not be trimmed");
            }
        });
    }

    fn trim(&self) -> io::Result<()> {
        let mut files = Vec::new();
        for kind in ["files", "previews"] {
            for place in entries(&self.dir.join(kind))? {
                for path in entries(&place)? {
                    // It may be gone by now, or be a download that is not complete.
                    let Ok(about) = fs::metadata(&path) else { continue };
                    files.push((about.modified()?, about.len(), path));
                }
            }
        }
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        files.sort_unstable();
        // The newest one stays even if it is too large, because somebody is about to open it.
        files.pop();
        for (_, size, path) in files {
            if total <= self.limit {
                break;
            }
            disk::remove_file(&path)?;
            let _ = path.parent().map(fs::remove_dir);
            total -= size;
        }
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Ok(found) => found.map(|entry| entry.map(|entry| entry.path())).collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// The complete file in a directory that has at most one.
fn find(place: &Path) -> Option<PathBuf> {
    let files = entries(place).ok()?;
    files.into_iter().find(|path| path.extension().is_none_or(|ending| ending != "part"))
}

/// Notes that the file was used. If that fails, it is only deleted sooner.
fn touch(path: &Path) {
    #[expect(clippy::disallowed_methods, reason = "file times are the system's own time")]
    let now = FileTimes::new().set_modified(SystemTime::now());
    let _ = File::open(path).and_then(|file| file.set_times(now));
}

/// For a file whose task was not opened since the start.
async fn ask_name(client: &Client, remote: &Id) -> Result<String, BackendError> {
    let request = Request::GetAttachments { ids: vec![remote.clone()], versions: true };
    match client.send(&request).await {
        Ok(Reply::Attachments(files)) => {
            let name = files.into_iter().next().and_then(|file| file.name);
            Ok(name.unwrap_or_else(|| "Attachment".to_owned()))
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

/// Pasted content on its way to Wrike. This is the only copy, so it is kept with the database and
/// not in the cache.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    dir: PathBuf,
}

impl Kept {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Each file gets a directory of its own, because Wrike shows its name.
    pub(crate) fn keep(&self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
        disk::private_dir(&self.dir)?;
        for number in entries(&self.dir)?.len().. {
            let place = self.dir.join(number.to_string());
            match fs::create_dir(&place) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                other => other?,
            }
            disk::private_dir(&place)?;
            let path = place.join(safe_file_name(name));
            disk::write_new(&path, bytes)?;
            disk::sync_dir(Some(&self.dir))?;
            return Ok(path);
        }
        Err(io::ErrorKind::StorageFull.into())
    }

    pub(crate) fn has(&self, path: &Path) -> bool {
        path.starts_with(&self.dir)
    }

    pub(crate) fn is_empty(&self) -> bool {
        entries(&self.dir).is_ok_and(|places| places.is_empty())
    }

    /// Wrike has it.
    pub(crate) fn release(&self, path: &Path) -> io::Result<()> {
        if !self.has(path) {
            return Ok(());
        }
        disk::remove_file(path)?;
        path.parent().map_or(Ok(()), fs::remove_dir)
    }

    /// Deletes old files that no edit names, as after a crash between upload and deletion.
    #[expect(clippy::disallowed_methods, reason = "file times are the system's own time")]
    pub(crate) fn sweep(&self, needed: &HashSet<PathBuf>) -> io::Result<()> {
        for place in entries(&self.dir)? {
            let files = entries(&place)?;
            let is_old = || -> io::Result<bool> {
                let age = SystemTime::now().duration_since(fs::metadata(&place)?.modified()?);
                Ok(age.is_ok_and(|age| age > FORGOTTEN))
            };
            if !files.iter().any(|path| needed.contains(path)) && is_old()? {
                disk::remove_dir(&place)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(dir: &Path, id: &str, size: usize, age: u64) -> PathBuf {
        let path = dir.join("files").join(id).join("a.bin");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![0; size]).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age);
        File::open(&path).unwrap().set_times(FileTimes::new().set_modified(time)).unwrap();
        path
    }

    #[test]
    fn the_cache_forgets_what_was_not_used_for_longest() {
        let dir = tempfile::tempdir().unwrap();
        let old = put(dir.path(), "1", 40, 300);
        let used = put(dir.path(), "2", 40, 200);
        let new = put(dir.path(), "3", 40, 100);
        touch(&used);
        Downloads::new(dir.path().to_owned(), 90).trim().unwrap();
        assert!(!old.exists() && !old.parent().unwrap().exists());
        assert!(used.exists() && new.exists());
        Downloads::new(dir.path().to_owned(), 10).trim().unwrap();
        assert!(used.exists() && !new.exists(), "the last used one stays, however large");
    }

    #[test]
    fn a_kept_file_stays_while_it_may_be_needed() {
        let dir = tempfile::tempdir().unwrap();
        let kept = Kept::new(dir.path().join("pasted"));
        assert!(kept.is_empty());
        let paths = ["a.png", "a.png", "b.png"].map(|name| kept.keep(name, b"x").unwrap());
        let age = |path: &Path| {
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
            let place = File::open(path.parent().unwrap()).unwrap();
            place.set_times(FileTimes::new().set_modified(time)).unwrap();
        };
        age(&paths[0]);
        age(&paths[1]);
        kept.sweep(&HashSet::from([paths[0].clone()])).unwrap();
        assert!(paths[0].exists(), "an edit names it");
        assert!(!paths[1].exists(), "old, and nobody needs it");
        assert!(paths[2].exists(), "an edit may still come");
        kept.release(&paths[2]).unwrap();
        assert!(!paths[2].exists());
        kept.release(Path::new("/etc/hostname")).unwrap();
        assert!(Path::new("/etc/hostname").exists(), "only what is ours");
    }
}
