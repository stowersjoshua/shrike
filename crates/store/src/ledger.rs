//! Which rows changed since somebody last looked.
//!
//! SQLite itself reports every row that a write touches, so no place that writes can forget to
//! say so. This is what keeps the work of a step apart from the number of edits that wait.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use model::{EditId, LinkId};
use rusqlite::Connection;

use crate::error::Result;
use crate::intent::IntentState;
use crate::record::{collect, value};
use crate::tx::Counts;

#[derive(Debug, Default)]
struct Rows {
    edits: BTreeSet<i64>,
    links: BTreeSet<i64>,
}

#[derive(Debug, Default)]
pub(crate) struct Ledger {
    /// Filled while statements run.
    reported: Arc<Mutex<Rows>>,
    /// For the sync engine, since it last asked.
    edits: BTreeSet<i64>,
    links: BTreeSet<i64>,
    /// The state of every edit that is not settled, to count them without reading them all.
    open: BTreeMap<i64, IntentState>,
    attention: usize,
}

impl Ledger {
    /// Starts to listen, and reads what is there.
    pub fn watch(&mut self, conn: &mut Connection) -> Result<()> {
        let reported = self.reported.clone();
        conn.update_hook(Some(move |_, _: &str, table: &str, row| {
            let edits = match table {
                "outbox" => true,
                "link_base" => false,
                _ => return,
            };
            let mut rows = reported.lock().unwrap_or_else(PoisonError::into_inner);
            let rows = if edits { &mut rows.edits } else { &mut rows.links };
            rows.insert(row);
        }))?;
        self.read_all(conn)
    }

    /// After a write failed, what was read during it was never true.
    pub fn read_all(&mut self, conn: &Connection) -> Result<()> {
        self.open.clear();
        self.attention = 0;
        let sql = "SELECT seq, state FROM outbox WHERE state <= 4";
        let rows = collect(conn, sql, [], |row| {
            Ok((row.get::<_, i64>(0)?, IntentState::from_code(row.get(1)?)?))
        })?;
        for (seq, state) in rows {
            self.note(seq, Some(state));
        }
        Ok(())
    }

    fn note(&mut self, seq: i64, state: Option<IntentState>) {
        let state = state.filter(|state| state.is_live() || state.needs_attention());
        let old = match state {
            Some(state) => self.open.insert(seq, state),
            None => self.open.remove(&seq),
        };
        let counts = |state: Option<IntentState>| {
            usize::from(state.is_some_and(IntentState::needs_attention))
        };
        self.attention = self.attention + counts(state) - counts(old);
    }

    /// The numbers that views show, as the statements so far have left them.
    pub fn counts(&mut self, conn: &Connection) -> Result<Counts> {
        let rows = {
            let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *reported)
        };
        self.links.extend(rows.links);
        for seq in rows.edits {
            let state = value(conn, "SELECT state FROM outbox WHERE seq = ?1", [seq])?;
            self.note(seq, state.map(IntentState::from_code).transpose()?);
            self.edits.insert(seq);
        }
        Ok(Counts { attention: self.attention, pending: self.open.len() - self.attention })
    }

    pub fn take_edits(&mut self) -> Vec<EditId> {
        std::mem::take(&mut self.edits).into_iter().map(EditId).collect()
    }

    pub fn take_links(&mut self) -> Vec<LinkId> {
        std::mem::take(&mut self.links).into_iter().map(LinkId).collect()
    }
}
