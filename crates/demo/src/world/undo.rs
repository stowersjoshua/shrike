//! Taking edits back, whether they were sent or not.

use jiff::Timestamp;
use model::{BackendError, EditId, Receipt, UndoToken};

use super::{Entry, State, Step, Touched, World};
use crate::plan::Op;

impl World {
    /// Each token works once; its receipt carries the token for the way back. If something is
    /// still in a folder that would go, nothing happens and the token stays good.
    pub(crate) fn undo(
        &mut self,
        token: UndoToken,
        now: Timestamp,
    ) -> Result<(Receipt, Touched), BackendError> {
        let steps = self.history.remove(&token).ok_or(BackendError::NotFound)?;
        let before = self.journal.clone();
        self.batch += 1;
        let mut touched = Touched::new();
        match self.take_back(&steps, now, &mut touched) {
            Ok(back) => {
                self.replay(&touched);
                let undo = self.remember(back);
                Ok((Receipt { undo, created: Vec::new(), folders: Vec::new() }, touched))
            }
            Err(error) => {
                self.journal = before;
                self.replay(&touched);
                self.history.insert(token, steps);
                Err(error)
            }
        }
    }

    fn take_back(
        &mut self,
        steps: &[Step],
        now: Timestamp,
        touched: &mut Touched,
    ) -> Result<Vec<Step>, BackendError> {
        let mut back = Vec::new();
        for step in steps.iter().rev() {
            match *step {
                Step::Entry(id) => {
                    let Some(entry) = self.journal.get(&id).cloned() else { continue };
                    touched.extend(self.touched([id]));
                    if entry.state == State::Dropped {
                        continue;
                    }
                    let mut inverse = entry.inverse.clone();
                    if entry.op.folder().is_some() {
                        // What the batch had put into the folder is out of it by now.
                        self.replay(touched);
                        if matches!(&inverse, Op::DropFolder(id) if !self.view.has_folder(*id)) {
                            continue;
                        }
                        self.allow(&inverse)?;
                    }
                    if entry.state != State::Confirmed {
                        self.drop_entry(id);
                        back.push(Step::Redo(id));
                        continue;
                    }
                    // A folder may have another name by now, and gets that one back.
                    let again = match &mut inverse {
                        Op::DropFolder(_) => self.view.inverse(&inverse).unwrap_or(entry.op),
                        _ => entry.op,
                    };
                    let edit = inverse.as_edit(&entry.edit);
                    let (batch, state) = (self.batch, State::Waiting);
                    let new = Entry { batch, op: inverse, inverse: again, edit, at: now, state };
                    let id = self.add(new);
                    touched.extend(self.touched([id]));
                    back.push(Step::Entry(id));
                }
                Step::Redo(id) => {
                    let Some(Entry { op, edit, .. }) = self.journal.get(&id).cloned() else {
                        continue;
                    };
                    self.replay(touched);
                    let Some(inverse) = self.view.inverse(&op) else { continue };
                    self.allow(&op)?;
                    let (batch, state) = (self.batch, State::Waiting);
                    let id = self.add(Entry { batch, op, inverse, edit, at: now, state });
                    touched.extend(self.touched([id]));
                    back.push(Step::Entry(id));
                }
            }
        }
        Ok(back)
    }

    /// Whether a folder can go or come back, as things are now.
    fn allow(&self, op: &Op) -> Result<(), BackendError> {
        match op {
            Op::DropFolder(folder) => self.view.check_empty(*folder),
            Op::PutFolder(folder) => self.view.check_place(folder),
            _ => Ok(()),
        }
    }

    /// Gives up an edit in trouble. Both halves of a move are one decision, and so are a new
    /// folder and the move that it was made for. Anything else in the folder keeps it.
    pub(super) fn discard(
        &mut self,
        id: EditId,
        touched: &mut Touched,
    ) -> Result<(), BackendError> {
        let Some(entry) = self.journal.get(&id).cloned() else { return Ok(()) };
        let before = self.journal.clone();
        for half in self.halves(&entry) {
            touched.extend(self.touched([half]));
            self.settle(half, State::Dropped);
        }
        self.replay(touched);
        if matches!(&entry.op, Op::PutFolder(folder) if self.view.has_folder(folder.id))
            && let Err(error) = self.allow(&entry.inverse)
        {
            self.journal = before;
            self.replay(touched);
            return Err(error);
        }
        self.drop_entry(id);
        Ok(())
    }

    /// The waiting edits of the same batch that make no sense without this one.
    fn halves(&self, entry: &Entry) -> Vec<EditId> {
        let new_folder = match &entry.op {
            Op::PutFolder(folder) => Some(folder.id),
            _ => None,
        };
        let goes_in = |op: &Op| {
            op.moves_in().filter(|_| new_folder.is_some_and(|id| op.needed_folders().contains(&id)))
        };
        let batch = || self.journal.iter().filter(|(_, e)| e.batch == entry.batch && e.live());
        let mut moved: Touched = batch().filter_map(|(_, e)| goes_in(&e.op)).collect();
        moved.extend(entry.op.moves_in());
        let is_half = |op: &Op| {
            goes_in(op).is_some() || op.moves_out().is_some_and(|task| moved.contains(&task))
        };
        batch().filter(|(_, e)| is_half(&e.op)).map(|(id, _)| *id).collect()
    }

    /// Takes an unsent or failed edit out of the journal.
    fn drop_entry(&mut self, id: EditId) {
        self.settle(id, State::Dropped);
        // Without the task or folder there is nothing left that later edits could change.
        let (task, folder) = match self.journal.get(&id).map(|entry| &entry.op) {
            Some(Op::Create(record)) => (Some(record.task.id), None),
            Some(Op::PutFolder(folder)) => (None, Some(folder.id)),
            _ => return,
        };
        for entry in self.journal.values_mut().filter(|entry| entry.live() || entry.parked()) {
            let is_of_task = task.is_some() && entry.op.task() == task;
            if is_of_task || (folder.is_some() && entry.op.folder() == folder) {
                entry.state = State::Dropped;
            }
        }
    }

    /// Ends the life of a waiting edit that will not reach Wrike for now. The next edit of the
    /// same value was made on top of it and must now expect what this one expected.
    pub(super) fn settle(&mut self, id: EditId, state: State) {
        let Some(entry) = self.journal.get_mut(&id) else { return };
        let was_live = entry.live();
        entry.state = state;
        let (slot, inverse) = (entry.op.slot(), entry.inverse.clone());
        if !was_live || slot.is_none() {
            return;
        }
        let later = self.journal.range_mut(id..).skip(1);
        let next = later.map(|(_, entry)| entry).find(|e| e.live() && e.op.slot() == slot);
        if let Some(next) = next {
            next.inverse = inverse;
        }
    }
}
