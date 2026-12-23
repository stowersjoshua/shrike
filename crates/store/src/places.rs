//! A task that goes from one place to another is taken out of the old one last. While the user has to
//! decide about the new place, it stays in the old one, in Wrike and here.

use model::{Edit, TaskId};

use crate::error::Result;
use crate::intent::{Entity, Entry, IntentState, unsettled_of};
use crate::record::Record;
use crate::tx::Tx;

/// Puts a task into a place.
pub(crate) fn adds(edit: &Edit) -> bool {
    matches!(edit, Edit::AddFolder(..) | Edit::AddParent(..))
}

/// Takes a task out of a place, and has not been sent.
pub(crate) fn leaves(entry: &Entry) -> bool {
    entry.state == IntentState::Queued
        && matches!(entry.edit, Edit::RemoveFolder(..) | Edit::RemoveParent(..))
}

fn is_nowhere(record: &Record) -> bool {
    record.task.folders.is_empty() && record.task.parents.is_empty()
}

impl Tx<'_> {
    /// The last unsent edit that takes this task out of a place, if the edits together leave it in
    /// none. A task that is deleted counts as well, because it can come back.
    pub(crate) fn leaves_nowhere(&mut self, task: TaskId) -> Result<Option<Entry>> {
        self.settle()?;
        let base = self.base_record(task.0)?.map(|(record, _)| (record, true));
        let mut waiting = unsettled_of(self.conn, Entity::Task(task))?;
        waiting.retain(|entry| !matches!(entry.edit, Edit::DeleteTask(_)));
        let shown = self.replay_task(task.0, base, &waiting)?;
        waiting.retain(leaves);
        Ok(waiting.pop().filter(|_| shown.as_ref().is_some_and(is_nowhere)))
    }

    /// Whether an edit puts a task into a folder that is not there any more.
    pub(crate) fn is_place_lost(&self, edit: &Edit) -> Result<bool> {
        match edit {
            Edit::AddFolder(_, folder) => self.is_folder_deleted(*folder),
            _ => Ok(false),
        }
    }

    /// Replays edits on a task. `None` if the task is not visible afterward.
    pub(crate) fn replay_task(
        &mut self,
        id: i64,
        base: Option<(Record, bool)>,
        entries: &[Entry],
    ) -> Result<Option<Record>> {
        let new: Vec<&Entry> = entries.iter().filter(|entry| adds(&entry.edit)).collect();
        let is_half = |entry: &Entry| {
            let is_undecided = |other: &&Entry| {
                other.state.needs_attention()
                    && (other.batch, other.entity) == (entry.batch, entry.entity)
            };
            leaves(entry) && new.iter().any(is_undecided)
        };
        let shown = self.replay_without(id, base.clone(), entries, is_half)?;
        let mut is_open = false;
        for entry in &new {
            // The engine is about to ask about a folder that is gone.
            is_open |= entry.state.needs_attention() || self.is_place_lost(&entry.edit)?;
        }
        let Some(record) = shown.as_ref().filter(|_| is_open) else { return Ok(shown) };
        let mut is_somewhere = !record.task.parents.is_empty();
        for folder in &record.task.folders {
            is_somewhere |= !self.is_folder_deleted(*folder)?;
        }
        if is_somewhere {
            return Ok(shown);
        }
        // It left the old place for one that it was to leave again.
        self.replay_without(id, base, entries, leaves)
    }
}
