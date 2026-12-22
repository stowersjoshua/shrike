//! What only the sync engine asks.

use api::Id;
use jiff::Timestamp;
use model::{LinkId, Scope, TaskId};

use crate::error::Result;
use crate::intent::Entity;
use crate::record::{self, collect, column, value};
use crate::view::View;

// The engine asks these in every step. Without the plus signs, SQLite prefers the index of
// `remote_id` and goes through every task there is.
const TO_REFETCH: &str =
    "SELECT lid, remote_id FROM task_base WHERE refetch = 1 AND +remote_id IS NOT NULL";
const LINKS_TO_FETCH: &str =
    "SELECT remote_id FROM link_base WHERE refetch = 1 AND +remote_id IS NOT NULL";

impl View<'_> {
    /// The task that comes first in a link and the one that waits for it, as Wrike last told us.
    /// Also for a link that is gone or about to be removed. `None` if Wrike never told.
    pub fn link_ends(&self, link: LinkId) -> Result<Option<(TaskId, TaskId)>> {
        let sql = "SELECT predecessor, successor FROM link_base
                   WHERE lid = ?1 AND predecessor IS NOT NULL AND successor IS NOT NULL";
        let ends = collect(self.conn, sql, [link.0], |row| {
            Ok((TaskId(row.get(0)?), TaskId(row.get(1)?)))
        })?;
        Ok(ends.into_iter().next())
    }

    /// The tasks that directly wait for this one in Wrike, whatever the user's edits will change.
    pub fn successors(&self, task: TaskId) -> Result<Vec<TaskId>> {
        let sql = "SELECT DISTINCT successor FROM link_base
                   WHERE predecessor = ?1 AND state = 1 AND successor IS NOT NULL";
        Ok(column(self.conn, sql, [task.0])?.into_iter().map(TaskId).collect())
    }

    /// The tasks that this one directly waits for in Wrike.
    pub fn predecessors(&self, task: TaskId) -> Result<Vec<TaskId>> {
        let sql = "SELECT DISTINCT predecessor FROM link_base
                   WHERE successor = ?1 AND state = 1 AND predecessor IS NOT NULL";
        Ok(column(self.conn, sql, [task.0])?.into_iter().map(TaskId).collect())
    }

    /// Tasks whose last answer could not be used.
    pub fn to_refetch(&self) -> Result<Vec<(TaskId, Id)>> {
        collect(self.conn, TO_REFETCH, [], |row| {
            Ok((TaskId(row.get(0)?), Id::from(row.get::<_, String>(1)?)))
        })
    }

    /// Links that some task names but whose ends we do not know.
    pub fn links_to_fetch(&self) -> Result<Vec<Id>> {
        Ok(column::<String>(self.conn, LINKS_TO_FETCH, [])?.into_iter().map(Id::from).collect())
    }

    /// All links we have, for reading their type and lag again.
    pub fn known_links(&self, scope: Scope) -> Result<Vec<Id>> {
        let mut out = Vec::new();
        for link in self.tasks(scope)?.links {
            out.extend(self.remote_id(Entity::Link(link.id))?);
        }
        Ok(out)
    }

    /// Tasks whose first missing answer waits for a second look.
    pub fn suspects(&self) -> Result<Vec<(TaskId, Id, Timestamp)>> {
        collect(
            self.conn,
            "SELECT lid, remote_id, missing_since FROM task_base
             WHERE missing_since IS NOT NULL AND state IN (1, 2) AND remote_id IS NOT NULL",
            [],
            |row| {
                let since = record::time(row.get(2)?)?;
                Ok((TaskId(row.get(0)?), Id::from(row.get::<_, String>(1)?), since))
            },
        )
    }

    /// See [`crate::Tx::set_feed`].
    pub fn feed(&self, name: &str) -> Result<Option<String>> {
        value(self.conn, "SELECT state FROM feed WHERE name = ?1", [name])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How SQLite is going to run a query.
    fn plan(store: &crate::Store, sql: &str) -> String {
        let read = |row: &rusqlite::Row<'_>| Ok(row.get::<_, String>(3)?);
        collect(&store.conn, &format!("EXPLAIN QUERY PLAN {sql}"), [], read).unwrap().join("; ")
    }

    /// These run in every step. With the index of all remote ids, each reads every task.
    #[test]
    fn what_has_to_be_read_again_is_found_without_looking_at_every_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::Store::open(dir.path()).unwrap();
        for (sql, index) in
            [(TO_REFETCH, "task_base_refetch"), (LINKS_TO_FETCH, "link_base_refetch")]
        {
            let plan = plan(&store, sql);
            assert!(plan.contains(index), "{plan}");
        }
    }
}
