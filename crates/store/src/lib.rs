//! SQLite store: server state, outbox, effective rows and search.
//!
//! The store keeps what Wrike last told us (*base*) and a durable list of the user's edits
//! (*outbox*). Views read *effective* rows: the base with the unsettled edits replayed on top.
//! Every write recomputes the rows it touches in the same transaction and returns a
//! [`ChangeSet`], so what is on disk is always consistent and views can patch themselves.
//!
//! - [`Store`] owns the only connection that writes. [`Store::write`] opens a [`Tx`]; the user's
//!   edits go in with [`Store::submit`].
//! - [`Reader`] is a read-only connection for use on another thread. It never waits for the writer.
//! - [`View`] has the queries, for both of them.
//!
//! The store decides nothing about when to fetch or send. It records what the sync engine tells
//! it, and refuses steps that would lose an edit. Design: `docs/research/sync-engine.md`.

mod apply;
mod apply_links;
mod approvals;
mod catalog;
mod compare;
mod display;
mod error;
mod folder_counts;
mod folders;
mod intent;
mod ledger;
mod missing;
mod news;
mod notes;
mod outbox;
mod places;
mod project;
mod questions;
mod record;
mod schema;
mod search;
mod sendable;
mod text;
mod tree;
mod tx;
mod view;
mod wire;

use std::fs::{self, OpenOptions, Permissions};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use jiff::Timestamp;
use model::{
    AttentionItem, Catalog, EditBatch, EditId, FolderCounts, LinkId, Receipt, Scope, SearchHit,
    SearchQuery, TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};

pub use apply::{Applied, Confirmed, RequestNo};
pub use error::StoreError;
pub use intent::{Entity, Intent, IntentState, Slot, Value};
pub use outbox::Trouble;
pub use outbox::links::Comeback;
pub use tx::{ChangeSet, Tx};
pub use view::View;
pub use wire::MARK_KEY;

use error::Result;
use ledger::Ledger;
use tx::Cache;
use view::CatalogCache;

const FILE: &str = "wrike.sqlite";

/// The writing side. There must be only one per directory.
#[derive(Debug)]
pub struct Store {
    conn: Connection,
    cache: Cache,
    dir: PathBuf,
    requests: u64,
    ledger: Ledger,
    /// For tests: how many more writes succeed.
    writes_left: Option<u32>,
}

impl Store {
    /// Opens the database of one account, creating it if needed. Only the user can read it.
    ///
    /// Edits that were being sent when the application stopped become uncertain.
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_with(dir, schema::MIGRATIONS)
    }

    /// The files of the database in this directory. While it is open, all of them are there. If one
    /// is deleted or replaced meanwhile, what is written afterward can be lost.
    pub fn files(dir: &Path) -> [PathBuf; 3] {
        ["", "-wal", "-shm"].map(|ending| dir.join(format!("{FILE}{ending}")))
    }

    fn open_with(dir: &Path, migrations: &[&str]) -> Result<Self> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
        let path = dir.join(FILE);
        // SQLite gives its side files the permissions of the main file, so that one comes first.
        OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(&path)?;
        for file in Self::files(dir) {
            match fs::set_permissions(file, Permissions::from_mode(0o600)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }

        let mut conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        tune(&conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // With NORMAL, a power failure can take back the last commits. They can be the user's.
        conn.pragma_update(None, "synchronous", "FULL")?;

        let migrated = schema::migrate(&mut conn, migrations)?;
        let mut store = Self {
            conn,
            cache: Cache::default(),
            dir: dir.to_owned(),
            requests: 0,
            ledger: Ledger::default(),
            writes_left: None,
        };
        store.start(migrated)?;
        store.ledger.watch(&mut store.conn)?;
        store.conn.execute_batch("PRAGMA optimize = 0x10002")?;
        Ok(store)
    }

    fn start(&mut self, migrated: bool) -> Result<()> {
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if view::meta::<String>(&tx, "device")?.is_none() {
            let device: String =
                tx.query_row("SELECT lower(hex(randomblob(12)))", [], |row| row.get(0))?;
            view::set_meta(&tx, "device", device)?;
        }
        let derived: Option<i64> = view::meta(&tx, "derived_version")?;
        if migrated || derived != Some(schema::DERIVED_VERSION) {
            rebuild(&tx, &mut self.cache)?;
            view::set_meta(&tx, "derived_version", schema::DERIVED_VERSION)?;
            view::bump(&tx, "generation")?;
        }
        tx.execute("UPDATE outbox SET state = 2 WHERE state = 1", [])?;
        let requests: i64 = view::meta(&tx, "requests")?.unwrap_or(0);
        self.requests = u64::try_from(requests).unwrap_or(0);
        tx.commit()?;
        Ok(())
    }

    /// Opens another connection for reading.
    pub fn reader(&self) -> Result<Reader> {
        Reader::open(&self.dir)
    }

    /// The number for a request that is about to leave.
    pub fn next_request(&mut self) -> RequestNo {
        self.requests += 1;
        RequestNo(self.requests)
    }

    /// Runs one write. If `f` fails, nothing of it is kept. Otherwise it is on disk when this
    /// returns, together with the recomputed rows.
    pub fn write<R>(&mut self, f: impl FnOnce(&mut Tx<'_>) -> Result<R>) -> Result<(R, ChangeSet)> {
        let result = self.try_write(f);
        if result.is_err() {
            self.cache.forget();
            self.ledger.read_all(&self.conn)?;
        }
        result
    }

    fn try_write<R>(&mut self, f: impl FnOnce(&mut Tx<'_>) -> Result<R>) -> Result<(R, ChangeSet)> {
        let transaction = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(left) = &mut self.writes_left {
            *left = left.checked_sub(1).ok_or_else(|| std::io::Error::other("the disk is full"))?;
        }
        let before = self.ledger.counts(&transaction)?;
        let mut tx = Tx::new(&transaction, &mut self.cache, self.requests);
        let out = f(&mut tx)?;
        let changes = tx.finish(before, &mut self.ledger)?;
        let requests = i64::try_from(self.requests).unwrap_or(i64::MAX);
        if view::meta(&transaction, "requests")? != Some(requests) {
            view::set_meta(&transaction, "requests", requests)?;
        }
        transaction.commit()?;
        Ok((out, changes))
    }

    /// Stores the edits of one user action. When this returns they are safe and visible.
    pub fn submit(&mut self, batch: &EditBatch, now: Timestamp) -> Result<(Receipt, ChangeSet)> {
        self.write(|tx| tx.enqueue(batch, now))
    }

    /// See [`Tx::undo`].
    pub fn undo(&mut self, token: UndoToken, now: Timestamp) -> Result<(Receipt, ChangeSet)> {
        self.write(|tx| tx.undo(token, now))
    }

    /// The edits that were added, changed or settled since the last call, whoever did it. Together
    /// with one look at [`View::unsettled`] at the start, this is all that has to be read to know
    /// what waits, however much that is.
    pub fn changed_edits(&mut self) -> Vec<EditId> {
        self.ledger.take_edits()
    }

    /// The links of which Wrike told something new since the last call.
    pub fn changed_links(&mut self) -> Vec<LinkId> {
        self.ledger.take_links()
    }

    /// For tests: counts how much SQLite has to do from now on, in steps of its virtual machine.
    /// Unlike time, this number is the same in every run.
    pub fn count_work(&mut self) -> Result<Arc<AtomicU64>> {
        let count = Arc::new(AtomicU64::new(0));
        let counted = count.clone();
        self.conn.progress_handler(
            1,
            Some(move || {
                counted.fetch_add(1, Ordering::Relaxed);
                false
            }),
        )?;
        Ok(count)
    }

    /// For tests: after this many writes, all others fail as if the disk was full.
    pub fn fail_after(&mut self, writes: u32) {
        self.writes_left = Some(writes);
    }

    /// Reads through the writing connection.
    pub fn view(&self) -> View<'_> {
        View { conn: &self.conn, catalog: &self.cache.catalog }
    }

    /// Computes all effective rows from scratch and compares them with the stored ones.
    /// Returns descriptions of differences; there should never be any.
    pub fn verify(&mut self) -> Result<Vec<String>> {
        self.cache.forget();
        let transaction = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = schema::dump_derived(&transaction)?;
        schema::clear_derived(&transaction)?;
        derive(&transaction, &mut self.cache)?;
        let after = schema::dump_derived(&transaction)?;
        transaction.rollback()?;
        self.cache.forget();
        let mut wrong: Vec<String> =
            before.difference(&after).map(|row| format!("stored but wrong: {row}")).collect();
        wrong.extend(after.difference(&before).map(|row| format!("missing: {row}")));
        let (kept, counted) = (self.ledger.counts(&self.conn)?, tx::Counts::read(&self.conn)?);
        if kept != counted {
            wrong.push(format!("the numbers are {counted:?}, not {kept:?}"));
        }
        wrong.extend(Tx::new(&self.conn, &mut self.cache, self.requests).check_links_back()?);
        Ok(wrong)
    }

    /// Tidies up. Call it about once a day.
    pub fn maintain(&mut self) -> Result<()> {
        self.conn.execute_batch("PRAGMA optimize")?;
        Ok(())
    }
}

/// Fills the derived tables anew.
fn rebuild(conn: &Connection, cache: &mut Cache) -> Result<()> {
    schema::recreate_derived(conn)?;
    derive(conn, cache)
}

/// Fills the derived tables, which are empty.
fn derive(conn: &Connection, cache: &mut Cache) -> Result<()> {
    let mut tx = Tx::new(conn, cache, 0);
    tx.work.tree = true;
    for (table, work) in [
        ("task_base", &mut tx.work.tasks),
        ("link_base", &mut tx.work.links),
        ("comment_base", &mut tx.work.comments),
        ("attachment_base", &mut tx.work.attachments),
    ] {
        work.extend(record::column::<i64>(conn, &format!("SELECT lid FROM {table}"), [])?);
    }
    tx.settle()
}

fn tune(conn: &Connection) -> Result<()> {
    conn.set_prepared_statement_cache_capacity(256);
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16_000)?;
    Ok(())
}

/// A read-only connection. Every call sees one consistent state, and writes going on at the same
/// time neither delay it nor show in it.
#[derive(Debug)]
pub struct Reader {
    conn: Connection,
    catalog: CatalogCache,
}

impl Reader {
    /// Opens the database that a [`Store`] has open in this directory.
    pub fn open(dir: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            dir.join(FILE),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        tune(&conn)?;
        Ok(Self { conn, catalog: CatalogCache::default() })
    }

    /// Runs several queries on the same state.
    pub fn read<R>(&self, f: impl FnOnce(&View<'_>) -> Result<R>) -> Result<R> {
        let tx = self.conn.unchecked_transaction()?;
        let out = f(&View { conn: &tx, catalog: &self.catalog })?;
        tx.commit()?;
        Ok(out)
    }

    pub fn catalog(&self) -> Result<Arc<Catalog>> {
        self.read(|view| view.catalog())
    }

    pub fn tasks(&self, scope: Scope) -> Result<TaskSet> {
        self.read(|view| view.tasks(scope))
    }

    pub fn patch(&self, scope: Scope, ids: &[TaskId]) -> Result<TaskPatch> {
        self.read(|view| view.patch(scope, ids))
    }

    pub fn folder_counts(&self) -> Result<FolderCounts> {
        self.read(|view| view.folder_counts())
    }

    pub fn detail(&self, task: TaskId) -> Result<Option<TaskDetail>> {
        self.read(|view| view.detail(task))
    }

    pub fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        self.read(|view| view.search(query))
    }

    pub fn attention(&self) -> Result<Vec<AttentionItem>> {
        self.read(|view| view.attention())
    }

    pub fn load_local(&self, key: &str) -> Result<Option<String>> {
        self.read(|view| view.load_local(key))
    }
}
