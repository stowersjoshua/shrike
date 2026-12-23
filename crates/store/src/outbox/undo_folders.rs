//! Undo must not leave anything where nobody can find it: no folder goes while something is in it,
//! and nothing comes back into a folder that is gone.

use jiff::Timestamp;
use model::{Edit, NewTask, TaskId};
use rusqlite::params;

use super::first_made;
use crate::error::{Result, StoreError};
use crate::folders::nowhere;
use crate::intent::{Entity, Entry, IntentState, Slot, Value, entries, unsettled_of};
use crate::places::{adds, leaves};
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

    /// The edit that makes something again. When its first folder went, a new task got the one that
    /// it was in then. If that is gone as well, one of the edits that come back with it knows where
    /// it was last.
    pub(super) fn where_it_was(&mut self, old: &Entry, again: &[Entry]) -> Result<Edit> {
        let mut edit = old.edit.clone();
        if let Edit::CreateTask(NewTask { folder: Some(folder), .. }) = &mut edit {
            self.settle()?;
            let folders = &self.catalog()?.folders;
            if !folders.contains_key(folder) {
                let mut homes =
                    again.iter().rev().filter(|e| e.entity == old.entity).filter_map(|e| {
                        let Edit::AddFolder(_, home) = e.edit else { return None };
                        folders.contains_key(&home).then_some(home)
                    });
                *folder = homes.next().unwrap_or(*folder);
            }
        }
        Ok(edit)
    }

    /// Whether an edit moves a task that the user has deleted, which Wrike does not know yet.
    pub(super) fn is_move_of_deleted(&self, entry: &Entry) -> Result<bool> {
        let Entity::Task(task) = entry.entity else { return Ok(false) };
        if !matches!(entry.slot, Slot::Folder(_) | Slot::Parent(_))
            || record::record(self.conn, task.0)?.is_some()
        {
            return Ok(false);
        }
        let waiting = unsettled_of(self.conn, entry.entity)?;
        Ok(waiting.iter().any(|e| e.shows() && matches!(e.edit, Edit::DeleteTask(_))))
    }

    /// A task that does not get its new place after all keeps the old one.
    pub(super) fn keep_old_place(&mut self, dropped: &Entry) -> Result<()> {
        let Entity::Task(task) = dropped.entity else { return Ok(()) };
        if !adds(&dropped.edit) {
            return Ok(());
        }
        let halves = entries(
            self.conn,
            "WHERE o.batch = ?1 AND o.entity_kind = 0 AND o.entity = ?2 AND o.state IN (0, 7)",
            [dropped.batch, task.0],
        )?;
        for other in halves {
            if !matches!(other.edit, Edit::RemoveFolder(..) | Edit::RemoveParent(..)) {
                continue;
            }
            // Above all, a move to a place that the task has not reached yet counts again.
            let mut earlier = self.carried(other.id)?;
            earlier.retain(|earlier| earlier.batch != other.batch);
            if leaves(&other) {
                self.discard(&other)?;
            } else {
                self.move_to(&other, IntentState::Discarded)?;
            }
            for earlier in &earlier {
                if self.is_place_lost(&earlier.edit)? {
                    self.move_to(earlier, IntentState::Discarded)?;
                } else {
                    self.bring_back(earlier)?;
                }
            }
        }
        // That place can be gone by now. Then it stays where it was before that.
        while let Some(other) = self.leaves_nowhere(task)? {
            self.discard(&other)?;
        }
        Ok(())
    }

    /// Of two moves, the first one can be undone and made again. Then its first half can be done
    /// already, below the later move, so the second half must not go on alone.
    fn keep_together(&mut self, task: TaskId) -> Result<()> {
        while let Some(leave) = self.leaves_nowhere(task)? {
            let (kind, lid) = leave.entity.code();
            let of_action = "WHERE o.batch = ?1 AND o.entity_kind = ?2 AND o.entity = ?3";
            let action = first_made(self.conn, &leave)?;
            let action = entries(self.conn, of_action, [action, kind, lid])?;
            if !action.iter().any(|entry| adds(&entry.edit)) {
                // The user only took it out.
                break;
            }
            self.discard(&leave)?;
        }
        Ok(())
    }

    /// Looks at everything that these edits can have put back, once all of them are undone.
    pub(super) fn check_places(&mut self, undone: &[Entry]) -> Result<()> {
        for entry in undone {
            if let (Entity::Task(task), Slot::Folder(_) | Slot::Parent(_)) =
                (entry.entity, entry.slot)
            {
                self.keep_together(task)?;
            }
        }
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
