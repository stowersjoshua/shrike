//! Files that Wrike does not have yet. Nothing that tidies up the copies of the others comes here.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use model::safe_file_name;

use super::lock;
use super::shelf::entries;
use crate::disk;

/// A pasted file that no edit names is deleted after this time. Until then, undoing and redoing
/// can still bring its edit back, so this is longer than [`sync::HISTORY`].
const FORGOTTEN: Duration = Duration::from_secs(31 * 24 * 3600);

/// Pasted content on its way to Wrike. This is the only copy, so it is kept with the database and
/// not in the cache.
#[derive(Clone, Debug)]
pub(crate) struct Kept {
    dir: PathBuf,
    /// The directories of files from this session. The edit that names one may be on its way, and
    /// their age says nothing if the clock was set.
    fresh: Arc<Mutex<HashSet<PathBuf>>>,
}

impl Kept {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir, fresh: Arc::default() }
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
            lock(&self.fresh).insert(place.clone());
            let path = place.join(safe_file_name(name));
            let written = disk::private_dir(&place)
                .and_then(|()| disk::write_new(&path, bytes))
                .and_then(|()| disk::sync_dir(Some(&self.dir)));
            if let Err(error) = written {
                // Half a file is of no use, and the disk may be full.
                lock(&self.fresh).remove(&place);
                let _ = disk::remove_dir(&place);
                return Err(error);
            }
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
        let Some(place) = path.parent() else { return Ok(()) };
        lock(&self.fresh).remove(place);
        fs::remove_dir(place)
    }

    /// Deletes old files that no edit names, as after a crash between upload and deletion.
    #[expect(clippy::disallowed_methods, reason = "file times are the system's own time")]
    pub(crate) fn sweep(&self, needed: &HashSet<PathBuf>) -> io::Result<()> {
        for place in entries(&self.dir)? {
            if lock(&self.fresh).contains(&place) {
                continue;
            }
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
    use std::fs::{File, FileTimes};

    use super::*;

    #[test]
    fn a_kept_file_stays_as_long_as_undoing_can_bring_its_edit_back() {
        let history = sync::HISTORY.unsigned_abs();
        assert!(FORGOTTEN > history, "{FORGOTTEN:?} is less than {history:?}");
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
        let last_session = Kept::new(dir.path().join("pasted"));
        last_session.sweep(&HashSet::from([paths[0].clone()])).unwrap();
        assert!(paths[0].exists(), "an edit names it");
        assert!(!paths[1].exists(), "old, and nobody needs it");
        assert!(paths[2].exists(), "an edit may still come");
        // Those of this session are not old, whatever the clock was set to meanwhile.
        age(&paths[2]);
        kept.sweep(&HashSet::new()).unwrap();
        assert!(paths[2].exists(), "the edit that names it may be on its way");
        kept.release(&paths[2]).unwrap();
        assert!(!paths[2].exists());
        kept.release(Path::new("/etc/hostname")).unwrap();
        assert!(Path::new("/etc/hostname").exists(), "only what is ours");
    }
}
