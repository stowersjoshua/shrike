//! Copies of the database, to look at how things were. Nothing is ever read back from one into the
//! database it came from.

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use model::{FolderId, InBin, TaskId};
use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::error::{Result, StoreError};
use crate::intent::Entity;
use crate::record::{exists, value};
use crate::tx::Tx;
use crate::view::{self, View};
use crate::{FILE, Reader, Store, news, schema};

/// What belongs to this moment or only to the user: drafts and saved views with the agents and
/// their keys, news, and how far the sync was. The edits that wait are needed, because the folders
/// are computed from them.
const NOT_COPIED: &str = "
    DELETE FROM local_value;
    DELETE FROM news;
    DELETE FROM watched;
    DELETE FROM feed;
";

impl Reader {
    /// Copies the database into this directory, which must not exist yet. Reading and writing go
    /// on meanwhile, and what is in the copy belongs together. When this returns, the copy
    /// survives a power failure; the name of the directory is up to the caller.
    pub fn copy_to(&self, dir: &Path) -> Result<()> {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
        let path = dir.join(FILE);
        // SQLite would let others read it. It takes an empty file as it is.
        OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        let name = path.to_str().ok_or_else(|| {
            std::io::Error::other("the path of the data has characters that are no text")
        })?;
        // Not within a transaction, so `read` cannot do this.
        self.conn.execute("VACUUM INTO ?1", [name])?;

        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        // Otherwise the text of a draft would still be in the file.
        conn.pragma_update(None, "secure_delete", true)?;
        conn.execute_batch(&format!("BEGIN; {NOT_COPIED} COMMIT;"))?;
        conn.close().map_err(|(_, error)| error)?;
        File::open(&path)?.sync_all()?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// Opens a copy. One that an older version made is brought up to date first. Reads all of it
    /// once to see whether it is damaged, so keep the reader.
    ///
    /// Never open a copy as a [`Store`] to sync with: its edits were sent long ago.
    pub fn open_copy(dir: &Path) -> Result<Self> {
        if !is_current(&dir.join(FILE))? {
            let store = Store::open(dir)?;
            // So that readers need no other files beside it.
            store.conn.pragma_update(None, "journal_mode", "DELETE")?;
        }
        Self::open(dir)
    }

    /// Which database this is, or was copied from. Numbers mean the same only within one.
    pub fn origin(&self) -> Result<Option<String>> {
        view::meta(&self.conn, "device")
    }

    /// Those of the tasks whose description Wrike has not told yet.
    pub fn unread(&self, tasks: &[TaskId]) -> Result<Vec<TaskId>> {
        self.read(|view| view.filter(tasks, |id| view.is_unread(*id)))
    }

    /// About how large a copy becomes.
    pub fn bytes(&self) -> Result<u64> {
        self.read(|view| {
            let sql = "SELECT page_count * page_size FROM pragma_page_count, pragma_page_size";
            let bytes: Option<i64> = value(view.conn, sql, [])?;
            Ok(bytes.and_then(|bytes| u64::try_from(bytes).ok()).unwrap_or_default())
        })
    }

    /// Those that can be restored, because they are in the recycle bin.
    pub fn in_bin(&self, tasks: &[TaskId], folders: &[FolderId]) -> Result<InBin> {
        self.read(|view| {
            let mut found = InBin {
                tasks: view.filter(tasks, |id| view.is_task_in_bin(*id))?,
                ..InBin::default()
            };
            for id in view.filter(folders, |id| view.is_folder_in_bin(*id))? {
                let mut cache = view.lookups()?;
                let missing = Tx::new(view.conn, &mut cache, 0).missing_places(id)?;
                found.folders.insert(id, missing);
            }
            Ok(found)
        })
    }

    /// Whether everything was loaded at least once.
    pub fn was_synced(&self) -> Result<bool> {
        self.read(|view| news::is_watched(view.conn))
    }
}

impl View<'_> {
    fn filter<T: Copy>(&self, all: &[T], is_one: impl Fn(&T) -> Result<bool>) -> Result<Vec<T>> {
        let mut some = Vec::new();
        for one in all {
            if is_one(one)? {
                some.push(*one);
            }
        }
        Ok(some)
    }

    /// Descriptions are loaded last.
    fn is_unread(&self, id: TaskId) -> Result<bool> {
        let sql = "SELECT 1 FROM task_base JOIN task_text USING (lid)
                   WHERE lid = ?1 AND state = 1 AND description = ''
                   AND json ->> 'description' IS NULL";
        exists(self.conn, sql, [id.0])
    }

    fn is_task_in_bin(&self, id: TaskId) -> Result<bool> {
        if exists(self.conn, "SELECT 1 FROM task WHERE lid = ?1", [id.0])? {
            return Ok(false);
        }
        let known = "SELECT 1 FROM task_base WHERE lid = ?1 AND state IN (1, 2)";
        Ok(exists(self.conn, known, [id.0])? || self.is_own(Entity::Task(id))?)
    }

    fn is_folder_in_bin(&self, id: FolderId) -> Result<bool> {
        if self.catalog()?.folders.contains_key(&id) {
            return Ok(false);
        }
        let state: Option<i64> =
            value(self.conn, "SELECT state FROM folder WHERE lid = ?1", [id.0])?;
        Ok(matches!(state, Some(1 | 2)) || self.is_own(Entity::Folder(id))?)
    }

    /// Whether the user made it and Wrike has not heard of it. It comes back like any other.
    fn is_own(&self, entity: Entity) -> Result<bool> {
        let mut cache = self.lookups()?;
        Ok(Tx::new(self.conn, &mut cache, 0).own_create(entity)?.is_some())
    }
}

/// Whether a copy can be read as it is. The error says that it is damaged or too new.
fn is_current(path: &Path) -> Result<bool> {
    let check = || -> Result<bool> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let answer: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if answer != "ok" {
            return Err(StoreError::Damaged(answer));
        }
        let found = schema::version(&conn)?;
        let known = i64::try_from(schema::MIGRATIONS.len()).unwrap_or(i64::MAX);
        if found > known {
            return Err(StoreError::TooNew { found, known });
        }
        if found == 0 {
            // An empty file is a valid database, but never a copy of ours.
            return Err(StoreError::Damaged("there is nothing in it".to_owned()));
        }
        let derived: Option<i64> = view::meta(&conn, "derived_version")?;
        Ok(found == known && derived == Some(schema::DERIVED_VERSION))
    };
    check().map_err(|error| match error {
        StoreError::Sqlite(error)
            if matches!(
                error.sqlite_error_code(),
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase | ErrorCode::CannotOpen)
            ) =>
        {
            StoreError::Damaged(error.to_string())
        }
        error => error,
    })
}
