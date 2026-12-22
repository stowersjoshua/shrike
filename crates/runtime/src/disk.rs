//! Private directories and files that are safe once written.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// How long the beginning of a database is that describes it, with the number at byte 60 that the
/// store counts its versions with: <https://www.sqlite.org/fileformat.html#the_database_header>
const HEADER: u64 = 100;

/// Creates the directory and those above it, for this user only.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))
}

/// Writes a new file. When this returns, the file survives a power failure.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    sync_dir(path.parent())
}

/// Replaces a file so that there is always a complete one.
pub(crate) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let next = path.with_extension("new");
    remove_file(&next)?;
    write_new(&next, bytes)?;
    fs::rename(&next, path)?;
    sync_dir(path.parent())
}

/// Makes the names in a directory survive a power failure.
pub(crate) fn sync_dir(dir: Option<&Path>) -> io::Result<()> {
    dir.map_or(Ok(()), |dir| File::open(dir)?.sync_all())
}

/// It is fine if there is none.
pub(crate) fn remove_file(path: &Path) -> io::Result<()> {
    ignore_absent(fs::remove_file(path))
}

pub(crate) fn remove_dir(dir: &Path) -> io::Result<()> {
    ignore_absent(fs::remove_dir_all(dir))
}

fn ignore_absent(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(crate) fn has_entries(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// Whether nothing was ever kept in a database, or it is gone. These are its files, as
/// [`store::Store::files`] names them. One that is damaged or cut off is not without data.
pub(crate) fn is_without_data([database, log, _]: &[PathBuf; 3]) -> io::Result<bool> {
    let mut start = Vec::new();
    match File::open(database) {
        Ok(file) => file.take(HEADER).read_to_end(&mut start)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    // All zero until the tables have reached this file. Until then they are in the log.
    let has_no_tables = start.len() as u64 == HEADER && start[60..64] == [0; 4];
    let has_no_log = || fs::metadata(log).map_or(true, |about| about.len() == 0);
    Ok(start.is_empty()
        || (has_no_tables && start.starts_with(b"SQLite format 3\0") && has_no_log()))
}

/// Which files have these names at the moment. If the answer changes, somebody deleted or replaced
/// one, and whoever has it open writes into nothing.
pub(crate) fn identities(paths: &[PathBuf]) -> Vec<Option<(u64, u64)>> {
    let identity = |about: fs::Metadata| (about.dev(), about.ino());
    paths.iter().map(|path| fs::metadata(path).ok().map(identity)).collect()
}

/// The right to use the data, which only one process has. The system takes it back when the process
/// ends, however it ends.
#[derive(Debug)]
pub(crate) struct Lock(File);

impl Drop for Lock {
    /// Closing the file is not enough while a program that is just being started still has it.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// `None` if another process has it.
pub(crate) fn lock(path: &Path) -> io::Result<Option<Lock>> {
    let file =
        OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}
