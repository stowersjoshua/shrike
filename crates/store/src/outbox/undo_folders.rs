//! Undo must not leave anything where nobody can find it: no folder goes while something is in it,
//! and nothing comes back into a folder that is gone.

use jiff::Timestamp;
use model::{Edit, NewTask};
use rusqlite::params;

use crate::error::{Result, StoreError};
use crate::folders::nowhere;
use crate::intent::{Entity, Entry, IntentState, Slot, Value, unsettled_of};
use crate::record::{self, run};
use crate::tx::Tx;

impl Tx<'_> {
    /// Refuses to take back an edit that made a folder, or brought it back, if something is in it.
    pub(super) fn check_vanishing(&mut self, entry: &Entry) -> Result<()> {
        let Entity::Folder(folder) = entry.entity else { return Ok(()) };
        if !matches!(entry.edit, Edit::CreateFolder(_) | Edit::RestoreFolder(_))
            || matches!(entry.state, IntentState::Canceled | IntentState::Discarded)
            || entry.seen == Value::Exists(true)
        {
            return Ok(());
        }
        for later in self.later_of(entry)? {
            if self.in_force(&later)? {
                return Ok(());
            }
        }
        self.settle()?;
        if !self.catalog()?.folders.contains_key(&folder) {
            return Ok(());
        }
        self.check_folder(&Edit::DeleteFolder(folder))
    }

    /// Makes an edit that puts something back. If the thing itself is gone, there is nothing to put
    /// back. But if only the folder is gone that a task was in, nobody would find the task.
    pub(super) fn push_if_there(
        &mut self,
        edit: &Edit,
        batch: i64,
        now: Timestamp,
        expected: Option<Value>,
    ) -> Result<()> {
        match (self.push(edit, batch, now, None, expected), edit) {
            (Err(StoreError::NotFound), Edit::AddFolder(task, _)) => {
                match record::task(self.conn, task.0)? {
                    Some(task) => Err(nowhere(&task.title)),
                    None => Ok(()),
                }
            }
            (Err(StoreError::NotFound), _) => Ok(()),
            (other, _) => other.map(|_| ()),
        }
    }

    /// Before a new folder goes that Wrike never had: a new task that was made in it, but has moved
    /// on since, is now made where it is.
    pub(super) fn let_go(&mut self, entity: Entity) -> Result<()> {
        let Entity::Folder(folder) = entity else { return Ok(()) };
        self.settle()?;
        for entry in self.dependents(entity, None)? {
            let (Edit::CreateTask(new), Entity::Task(task)) = (&entry.edit, entry.entity) else {
                continue;
            };
            let Some(shown) = record::task(self.conn, task.0)? else { continue };
            if new.folder != Some(folder) || shown.folders.contains(&folder) {
                continue;
            }
            let home = shown.folders.first().copied();
            let edit = Edit::CreateTask(NewTask { folder: home, ..new.clone() });
            run(
                self.conn,
                "UPDATE outbox SET edit = ?2 WHERE seq = ?1",
                params![entry.id.0, serde_json::to_string(&edit)?],
            )?;
            let named = "DELETE FROM outbox_target WHERE seq = ?1 AND kind = 4";
            run(self.conn, named, [entry.id.0])?;
            if let Some(home) = home {
                let named = "INSERT INTO outbox_target(kind, lid, seq, own) VALUES (4, ?1, ?2, 0)";
                run(self.conn, named, [home.0, entry.id.0])?;
            }
            // The moves in between are not needed any more.
            for later in unsettled_of(self.conn, entry.entity)? {
                let is_move =
                    matches!(later.slot, Slot::Folder(id) if id == folder || Some(id) == home);
                if is_move && later.state == IntentState::Queued {
                    self.combine(&later)?;
                }
            }
            self.touch(&entry)?;
        }
        Ok(())
    }

    /// Looks at everything that these edits can have put back, once all of them are undone.
    pub(super) fn check_places(&mut self, undone: &[Entry]) -> Result<()> {
        self.settle()?;
        for entry in undone {
            match &entry.edit {
                Edit::DeleteTask(task) | Edit::AddFolder(task, _) | Edit::RemoveFolder(task, _) => {
                    self.check_task_place(*task)?;
                }
                Edit::CreateTask(_) => {
                    if let Entity::Task(task) = entry.entity {
                        self.check_task_place(task)?;
                    }
                }
                Edit::DeleteFolder(_) | Edit::CreateFolder(_) => {
                    if let Entity::Folder(folder) = entry.entity
                        && self.catalog()?.folders.contains_key(&folder)
                    {
                        self.places_for(folder)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
