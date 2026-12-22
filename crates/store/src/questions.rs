//! What only the sync engine asks.

use api::{Id, wire};
use jiff::Timestamp;
use model::{Edit, EditId, FolderId, LinkId, Schedule, TaskId};

use crate::apply::Confirmed;
use crate::error::Result;
use crate::intent::{Entity, Intent, Slot, Value, entry};
use crate::outbox::{first_made, task_value};
use crate::record::{self, collect, column, exists, value};
use crate::tx::Tx;
use crate::view::View;
use crate::wire as convert;

// The engine asks these in every step. Without the plus signs, SQLite prefers the index of
// `remote_id` and goes through every task there is.
const TO_REFETCH: &str =
    "SELECT lid, remote_id FROM task_base WHERE refetch = 1 AND +remote_id IS NOT NULL";
const LINKS_TO_FETCH: &str =
    "SELECT remote_id FROM link_base WHERE refetch = 1 AND +remote_id IS NOT NULL";

/// Within how many seconds after a write a read may still show what was there before.
const JUST_NOW: i64 = 60;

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
    /// Also because of a link that is missing in a list and is asked for again.
    pub fn successors(&self, task: TaskId) -> Result<Vec<TaskId>> {
        let sql = "SELECT DISTINCT successor FROM link_base
                   WHERE predecessor = ?1 AND (state = 1 OR refetch = 1)
                     AND successor IS NOT NULL";
        Ok(column(self.conn, sql, [task.0])?.into_iter().map(TaskId).collect())
    }

    /// The tasks that this one directly waits for in Wrike, because of the same links.
    pub fn predecessors(&self, task: TaskId) -> Result<Vec<TaskId>> {
        let sql = "SELECT DISTINCT predecessor FROM link_base
                   WHERE successor = ?1 AND (state = 1 OR refetch = 1)
                     AND predecessor IS NOT NULL";
        Ok(column(self.conn, sql, [task.0])?.into_iter().map(TaskId).collect())
    }

    /// When a task was last changed in Wrike, as far as we know. Also for one in the recycle bin.
    pub fn changed_at(&self, task: TaskId) -> Result<Option<Timestamp>> {
        let sql = "SELECT updated FROM task_base WHERE lid = ?1";
        value::<Option<i64>>(self.conn, sql, [task.0])?.flatten().map(record::time).transpose()
    }

    /// The same for a folder.
    pub fn folder_changed_at(&self, folder: FolderId) -> Result<Option<Timestamp>> {
        let sql = "SELECT updated FROM folder WHERE lid = ?1";
        value::<Option<i64>>(self.conn, sql, [folder.0])?.flatten().map(record::time).transpose()
    }

    /// Whether a folder is deleted in Wrike, as far as we know. One that Wrike does not have yet
    /// is not.
    pub fn is_folder_gone(&self, folder: FolderId) -> Result<bool> {
        let sql = "SELECT 1 FROM folder WHERE lid = ?1 AND state IN (2, 3)";
        exists(self.conn, sql, [folder.0])
    }

    /// Every folder that is there in Wrike as far as we know, also if the user is deleting it.
    pub fn folders_here(&self) -> Result<Vec<FolderId>> {
        let sql = "SELECT lid FROM folder WHERE state = 1 AND remote_id IS NOT NULL";
        Ok(column(self.conn, sql, [])?.into_iter().map(FolderId).collect())
    }

    /// Whether a folder exists in Wrike and is not deleted, as far as we know. Of one that Wrike
    /// only names, because the user may not see it, we know nothing.
    pub fn is_folder_here(&self, folder: FolderId) -> Result<bool> {
        let sql = "SELECT 1 FROM folder WHERE lid = ?1 AND state = 1 AND remote_id IS NOT NULL";
        exists(self.conn, sql, [folder.0])
    }

    /// The folders that are directly in this one in Wrike, as far as we know.
    pub fn folders_there(&self, folder: FolderId) -> Result<Vec<FolderId>> {
        let sql = "SELECT e.child FROM folder_edge e JOIN folder f ON f.lid = e.child
                   WHERE e.parent = ?1 AND f.state = 1 AND f.remote_id IS NOT NULL
                   ORDER BY e.child";
        Ok(column(self.conn, sql, [folder.0])?.into_iter().map(FolderId).collect())
    }

    /// The tasks that are directly in a folder in Wrike, as far as we know.
    pub fn tasks_there(&self, folder: FolderId) -> Result<Vec<TaskId>> {
        let sql = "SELECT h.task FROM task_home h JOIN task_base b ON b.lid = h.task
                   WHERE h.folder = ?1 AND b.state = 1 ORDER BY h.task";
        let mut found = Vec::new();
        for id in column(self.conn, sql, [folder.0])?.into_iter().map(TaskId) {
            if self.server_task(id)?.is_some_and(|task| task.folders.contains(&folder)) {
                found.push(id);
            }
        }
        Ok(found)
    }

    /// Whether a task is in the recycle bin, as far as we know.
    pub fn is_in_bin(&self, task: TaskId) -> Result<bool> {
        exists(self.conn, "SELECT 1 FROM task_base WHERE lid = ?1 AND state = 2", [task.0])
    }

    /// Whether a folder is directly in another one in Wrike, as far as we know.
    pub fn is_folder_in(&self, folder: FolderId, parent: FolderId) -> Result<bool> {
        let sql = "SELECT 1 FROM folder_edge WHERE child = ?1 AND parent = ?2";
        exists(self.conn, sql, [folder.0, parent.0])
    }

    /// The dates that the user gave a task, with the edits that did it, oldest first. Only those
    /// that Wrike has or had, and that belong to the same action as `than` or to a later one:
    /// moving a task moves those that wait for it, except where the user said otherwise. An answer
    /// to a question about an edit counts as made at that time.
    pub fn own_dates(&self, task: TaskId, than: EditId) -> Result<Vec<(EditId, Schedule)>> {
        let since = first_made(self.conn, &entry(self.conn, than)?)?;
        let sql = "SELECT seq FROM outbox
                   WHERE entity_kind = 0 AND entity = ?1 AND slot = 'schedule'
                     AND state IN (5, 7) AND max(batch, ifnull(insisted, 0)) >= ?2
                   ORDER BY max(batch, ifnull(insisted, 0)), ifnull(insisted, 0), seq";
        let mut dates = Vec::new();
        for id in column::<i64>(self.conn, sql, [task.0, since])? {
            let entry = entry(self.conn, EditId(id))?;
            if let Edit::SetSchedule(_, wanted) = entry.edit {
                dates.push((entry.id, wanted));
            }
        }
        Ok(dates)
    }

    /// The last edit that can still change the dates of a task or delete it. Also if it waits for
    /// the user, unless `known` is a later edit: then it changes nothing until there is an answer.
    pub fn waiting_dates(&self, task: TaskId, known: Option<EditId>) -> Result<Option<EditId>> {
        let sql = "SELECT max(seq) FROM outbox
                   WHERE entity_kind = 0 AND entity = ?1 AND slot IN ('schedule', 'exists')
                     AND (state <= 2 OR state <= 4 AND seq > ?2)";
        let known = known.map_or(0, |known| known.0);
        Ok(value::<Option<i64>>(self.conn, sql, [task.0, known])?.flatten().map(EditId))
    }

    /// The settled edit that has the last word about the dates of a task, if it was not taken back.
    pub fn last_dates(&self, task: TaskId) -> Result<Option<EditId>> {
        let sql = "SELECT seq FROM outbox
                   WHERE entity_kind = 0 AND entity = ?1 AND slot = 'schedule'
                     AND state IN (5, 7, 9)
                   ORDER BY max(batch, ifnull(insisted, 0)) DESC,
                     ifnull(insisted, 0) DESC, -- An answer comes after the edits of that action.
                     seq DESC
                   LIMIT 1";
        Ok(value::<i64>(self.conn, sql, [task.0])?.map(EditId))
    }

    /// Whether the user's own last edit of the same thing took away what this one wants, only a
    /// moment before. Then a read that shows it can be from before that edit arrived.
    pub fn was_just_replaced(&self, intent: &Intent) -> Result<bool> {
        let (kind, lid) = intent.entity.code();
        let sql = "SELECT max(seq) FROM outbox
                   WHERE entity_kind = ?1 AND entity = ?2 AND slot = ?3 AND seq < ?4 AND state = 5";
        let key = (kind, lid, intent.slot.key(), intent.id.0);
        let Some(last) = value::<Option<i64>>(self.conn, sql, key)?.flatten() else {
            return Ok(false);
        };
        let last = entry(self.conn, EditId(last))?;
        let apart = intent.created.as_second() - last.created.as_second();
        Ok(last.expected == intent.wanted && (0..=JUST_NOW).contains(&apart))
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

    /// Whether some task names this link and we do not know its ends, or not whether it is there.
    pub fn is_link_to_fetch(&self, link: &Id) -> Result<bool> {
        let sql = "SELECT refetch = 1 FROM link_base WHERE remote_id = ?1";
        Ok(value(self.conn, sql, [link.as_str()])?.unwrap_or(false))
    }

    /// Which tasks are below which others: each subtask with its parent tasks, by Wrike's ids.
    pub fn parents_of_subtasks(&self) -> Result<Vec<(Id, Id)>> {
        let sql = "SELECT child.remote_id, parent.remote_id FROM task_parent p
                   JOIN task_base child ON child.lid = p.child
                   JOIN task_base parent ON parent.lid = p.parent
                   WHERE child.remote_id IS NOT NULL AND parent.remote_id IS NOT NULL";
        let pair =
            |row: &rusqlite::Row<'_>| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?));
        let pairs = collect(self.conn, sql, [], pair)?;
        Ok(pairs.into_iter().map(|(child, parent)| (child.into(), parent.into())).collect())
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

impl Tx<'_> {
    /// What the answer to an edit says about the slot of the edit. `None` if it does not say.
    pub fn told_value(&mut self, edit: &Intent, told: &Confirmed<'_>) -> Result<Option<Value>> {
        let (task, told) = match (told, edit.entity) {
            (Confirmed::Task(told), Entity::Task(task)) => (task, *told),
            (Confirmed::Link(told), Entity::Link(_)) => {
                let kind = convert::link_kind(told.relation_type.as_ref());
                return Ok(Some(Value::Link(Some((kind, told.lag_time.unwrap_or(0))))));
            }
            (Confirmed::Folder(told), Entity::Folder(_)) => {
                let is_deleted = told.scope.as_ref().map(wire::ItemScope::is_deleted);
                return Ok(match edit.slot {
                    Slot::Title => told.title.clone().map(Value::Text),
                    _ => is_deleted.map(|is_deleted| Value::Exists(!is_deleted)),
                });
            }
            _ => return Ok(None),
        };
        let says = match edit.slot {
            Slot::Exists => told.scope.is_some(),
            Slot::Title => told.title.is_some(),
            Slot::Status => told.custom_status_id.is_some(),
            Slot::Importance => told.importance.is_some(),
            Slot::Schedule => told.dates.is_some(),
            Slot::Description => told.description.is_some(),
            Slot::Field(_) => told.custom_fields.is_some(),
            Slot::Assignee(_) => told.responsible_ids.is_some(),
            Slot::Folder(_) => told.parent_ids.is_some(),
            Slot::Parent(_) => told.super_task_ids.is_some(),
            Slot::Place => told.priority.is_some(),
            Slot::Whole => false,
        };
        if !says {
            return Ok(None);
        }
        if edit.slot == Slot::Exists {
            let is_deleted = told.scope.as_ref().is_some_and(wire::ItemScope::is_deleted);
            return Ok(Some(Value::Exists(!is_deleted)));
        }
        let record = self.resolve_task(task.0, told.clone())?;
        Ok(Some(task_value(edit.slot, Some(&record))))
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
