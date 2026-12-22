//! What the pretended server does with an edit, and what the user decides if it refuses.

use std::sync::Arc;

use jiff::Timestamp;
use model::{BackendError, Edit, EditId, Problem, Resolution, SyncState, TaskId};

use super::{Entry, State, Touched, World};
use crate::describe::describe;
use crate::plan::Op;

impl World {
    /// Lets the pretended server answer the waiting edits, oldest first.
    pub(crate) fn send(&mut self, now: Timestamp, held_too: bool) -> Touched {
        let due: Vec<EditId> = self
            .journal
            .iter()
            .filter(|(_, e)| e.state == State::Waiting || (held_too && e.state == State::Held))
            .map(|(id, _)| *id)
            .collect();
        let touched = self.touched(due.iter().copied());
        for id in due {
            self.send_one(id, now);
        }
        self.replay(&touched);
        touched
    }

    fn send_one(&mut self, id: EditId, now: Timestamp) {
        let Some(entry) = self.journal.get(&id).cloned() else { return };
        if !entry.live() || self.has_to_wait(id, &entry) {
            return;
        }
        let refusal = self
            .refuse_next
            .pop_front()
            .or_else(|| self.rule.as_ref().and_then(|rule| rule(&entry.edit)));
        if let Some(message) = refusal {
            return self.settle(id, State::Parked(Problem::Rejected { message }));
        }
        let gone = |task: TaskId| self.base.records.get(&task).is_none_or(|record| record.deleted);
        let brings_back = matches!(entry.op, Op::Create(_) | Op::Task(Edit::RestoreTask(_)));
        if !brings_back && entry.op.task().is_some_and(gone) {
            return self.settle(id, State::Parked(Problem::TaskGone));
        }
        if let Op::DropFolder(folder) = &entry.op {
            // Somebody may have put something into it. If it is gone already, all is well.
            if let Err(BackendError::Invalid(message)) = self.base.check_empty(*folder) {
                return self.settle(id, State::Parked(Problem::Rejected { message }));
            }
        } else {
            let needed = entry.op.needed_folders();
            if let Some(first) = needed.first()
                && !needed.iter().any(|folder| self.base.has_folder(*folder))
            {
                let title = self.folder_title(*first).unwrap_or_default();
                return self.settle(id, State::Parked(Problem::FolderGone { title }));
            }
        }
        // What Wrike has now, in the form of the edit that would set it.
        let theirs = self.base.inverse(&entry.op);
        if let Some(theirs) =
            theirs.filter(|theirs| entry.op.slot().is_some() && !same_value(theirs, &entry.inverse))
        {
            let problem = Problem::Conflict {
                mine: describe(self.catalog(), &entry.op),
                theirs: describe(self.catalog(), &theirs),
            };
            return self.settle(id, State::Parked(problem));
        }
        self.confirm(id, &entry.op, now);
    }

    /// Whether an earlier edit has to arrive first. A folder that Wrike refused keeps everything
    /// for it here until the user has decided, and a task leaves its old folder only when it is in
    /// the new one. Otherwise it would be nowhere.
    fn has_to_wait(&self, id: EditId, entry: &Entry) -> bool {
        let op = &entry.op;
        let (folders, tasks) = (op.needed_folders(), op.needed_tasks());
        self.journal.range(..id).any(|(_, earlier)| match &earlier.op {
            Op::PutFolder(folder) if earlier.live() || earlier.parked() => {
                folders.contains(&folder.id)
            }
            Op::Create(record) if earlier.live() => tasks.contains(&record.task.id),
            other if earlier.live() || earlier.parked() => {
                let is_half = |task| other.moves_in() == Some(task);
                earlier.batch == entry.batch && op.moves_out().is_some_and(is_half)
            }
            _ => false,
        })
    }

    fn confirm(&mut self, id: EditId, op: &Op, now: Timestamp) {
        self.base.apply(op, now, SyncState::Synced);
        self.give_link(op);
        if let Some(entry) = self.journal.get_mut(&id) {
            entry.state = State::Confirmed;
        }
    }

    /// What is new in Wrike gets an address there.
    pub(super) fn give_link(&mut self, op: &Op) {
        match op {
            Op::Create(record) => {
                if let Some(record) = self.base.records.get_mut(&record.task.id) {
                    record.task.permalink = Some(crate::builder::permalink(record.task.id.0));
                }
            }
            Op::PutFolder(folder) => {
                let catalog = Arc::make_mut(&mut self.base.catalog);
                if let Some(folder) = catalog.folders.get_mut(&folder.id) {
                    let link = || crate::builder::permalink(folder.id.0);
                    folder.permalink = folder.permalink.take().or_else(|| Some(link()));
                }
            }
            _ => {}
        }
    }

    pub(crate) fn resolve_problem(
        &mut self,
        id: EditId,
        how: Resolution,
        now: Timestamp,
    ) -> Result<Touched, BackendError> {
        let entry = self.journal.get(&id).filter(|entry| entry.parked()).cloned();
        let entry = entry.ok_or(BackendError::NotFound)?;
        let mut touched = self.touched([id]);
        match how {
            Resolution::Discard => self.discard(id, &mut touched)?,
            Resolution::UseMine => {
                match &entry.state {
                    State::Parked(Problem::TaskGone) => {
                        let restore = entry.op.task().map(|task| Op::Task(Edit::RestoreTask(task)));
                        restore.iter().for_each(|op| self.base.apply(op, now, SyncState::Synced));
                    }
                    State::Parked(Problem::FolderGone { .. }) => {
                        let needed = entry.op.needed_folders();
                        let old = needed.iter().find_map(|id| self.base.bin.get(id)).cloned();
                        let restore = old.map(|old| Op::PutFolder(Box::new(old)));
                        restore.iter().for_each(|op| self.base.apply(op, now, SyncState::Synced));
                    }
                    _ => {}
                }
                // The user has seen Wrike's value now, so it is no longer a surprise.
                let inverse = self.base.inverse(&entry.op);
                if let Some(entry) = self.journal.get_mut(&id) {
                    entry.state = if inverse.is_some() { State::Waiting } else { State::Confirmed };
                    entry.inverse = inverse.unwrap_or_else(|| entry.inverse.clone());
                }
            }
        }
        touched.extend(self.touched([id]));
        self.replay(&touched);
        Ok(touched)
    }
}

/// Compares what two operations would set, whichever way they are written.
fn same_value(a: &Op, b: &Op) -> bool {
    match (a, b) {
        (Op::PutComment { comment: a, .. }, Op::PutComment { comment: b, .. }) => {
            a.markup == b.markup
        }
        _ => a == b,
    }
}
