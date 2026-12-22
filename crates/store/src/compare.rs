//! Comparing lists of ids with what we have. Such a list proves nothing by itself, because tasks can
//! move while its pages are read. So the answers are only suspects, to be read by id.

use std::collections::HashSet;

use api::{Id, wire};
use model::FolderId;
use rusqlite::OptionalExtension as _;

use crate::error::Result;
use crate::project::PRESENT;
use crate::record::column;
use crate::tx::Tx;
use crate::view::View;

impl View<'_> {
    /// Those of the listed tasks, with at least their ids and times, that we do not know or know
    /// only in an older state.
    pub fn outdated(&self, listed: &[wire::Task]) -> Result<Vec<Id>> {
        let mut found = Vec::new();
        for task in listed {
            let known: Option<(i64, Option<i64>)> = self
                .conn
                .prepare_cached("SELECT state, updated FROM task_base WHERE remote_id = ?1")?
                .query_row([task.id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            let listed_at = task.updated_date.map(|t| t.as_second());
            if !matches!(known, Some((PRESENT, updated)) if updated >= listed_at) {
                found.push(task.id.clone());
            }
        }
        Ok(found)
    }

    /// Wrike's ids of all links that we have there. Wrike does not report changes of links, so they
    /// have to be read again from time to time.
    pub fn known_links(&self, folder: Option<FolderId>) -> Result<Vec<Id>> {
        let ids: Vec<String> = match folder {
            None => column(
                self.conn,
                "SELECT remote_id FROM link_base WHERE state = 1 AND remote_id IS NOT NULL",
                [],
            )?,
            Some(folder) => column(
                self.conn,
                "SELECT l.remote_id FROM link_base l
                 WHERE l.state = 1 AND l.remote_id IS NOT NULL AND EXISTS (
                   SELECT 1 FROM task_home h JOIN folder_closure c ON c.descendant = h.folder
                   WHERE c.ancestor = ?1 AND h.task IN (l.predecessor, l.successor))",
                [folder.0],
            )?,
        };
        Ok(ids.into_iter().map(Id::from).collect())
    }
}

impl Tx<'_> {
    /// Tasks that we have in a folder, or anywhere, and that a full list of it does not name.
    pub fn not_listed(
        &mut self,
        folder: Option<FolderId>,
        listed: &HashSet<Id>,
    ) -> Result<Vec<Id>> {
        self.settle()?;
        // While the user moves a task, Wrike and we have it in different places.
        let is_settled = "NOT EXISTS (
            SELECT 1 FROM outbox o WHERE o.entity_kind = 0 AND o.entity = b.lid
              AND o.state <= 4 AND (o.slot LIKE 'folder:%' OR o.slot LIKE 'parent:%'))";
        let have: Vec<String> = match folder {
            None => column(
                self.conn,
                &format!(
                    "SELECT b.remote_id FROM task_base b
                     WHERE b.state = 1 AND b.remote_id IS NOT NULL AND {is_settled} ORDER BY b.lid"
                ),
                [],
            )?,
            Some(folder) => column(
                self.conn,
                &format!(
                    "SELECT DISTINCT b.remote_id FROM folder_closure c
                     JOIN task_home h ON h.folder = c.descendant JOIN task_base b ON b.lid = h.task
                     WHERE c.ancestor = ?1 AND b.state = 1 AND b.remote_id IS NOT NULL
                       AND {is_settled} ORDER BY b.lid"
                ),
                [folder.0],
            )?,
        };
        Ok(have.into_iter().map(Id::from).filter(|id| !listed.contains(id)).collect())
    }
}
