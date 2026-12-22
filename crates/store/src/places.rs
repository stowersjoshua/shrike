//! A task that goes from one place to another is taken out of the old one last. While the user has to
//! decide about the new place, it stays in the old one, in Wrike and here.

use model::Edit;

use crate::error::Result;
use crate::intent::{Entry, IntentState};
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

impl Tx<'_> {
    /// Replays edits on a task. `None` if the task is not visible afterward.
    pub(crate) fn replay_task(
        &mut self,
        id: i64,
        base: Option<(Record, bool)>,
        entries: &[Entry],
    ) -> Result<Option<Record>> {
        let undecided: Vec<&Entry> = entries
            .iter()
            .filter(|entry| adds(&entry.edit) && entry.state.needs_attention())
            .collect();
        if undecided.is_empty() {
            return self.replay_without(id, base, entries, |_| false);
        }
        let is_half = |entry: &Entry| {
            let same = |other: &&Entry| (other.batch, other.entity) == (entry.batch, entry.entity);
            leaves(entry) && undecided.iter().any(same)
        };
        let shown = self.replay_without(id, base.clone(), entries, is_half)?;
        let is_nowhere =
            |record: &Record| record.task.folders.is_empty() && record.task.parents.is_empty();
        if !shown.as_ref().is_some_and(is_nowhere) {
            return Ok(shown);
        }
        // It left the old place for one that it was to leave again.
        self.replay_without(id, base, entries, leaves)
    }
}
