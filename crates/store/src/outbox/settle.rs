//! What becomes of edits on their way to Wrike, and what the user decides about those that got into
//! trouble.

use api::wire;
use jiff::{SignedDuration, Timestamp};
use model::{Edit, EditId, FieldValue, FolderId, Resolution, TaskId};
use rusqlite::params;

use super::Trouble;
use crate::apply::{Applied, Confirmed, RequestNo};
use crate::error::{Result, StoreError, invalid};
use crate::intent::{
    Entity, Entry, IntentState, Returns, Slot, StoredProblem, Value, entries, entry, set_state,
};
use crate::project::{GONE, IN_BIN, PRESENT};
use crate::record::{column, exists, run, value};
use crate::tx::Tx;

impl Tx<'_> {
    /// Records that a request with these edits is about to leave. Commit this before sending.
    pub fn mark_sending(&mut self, edits: &[EditId]) -> Result<()> {
        self.step(|tx| {
            for id in edits {
                let entry = tx.expect(*id, &[IntentState::Queued], IntentState::Sending)?;
                tx.note_links_that_go(&entry)?;
                run(
                    tx.conn,
                    "UPDATE outbox SET state = 1, attempts = attempts + 1, next_at = NULL, answered = NULL,
                       sent_upto = ifnull(sent_upto, (SELECT max(seq) FROM outbox))
                     WHERE seq = ?1",
                    [id.0],
                )?;
            }
            Ok(())
        })
    }

    /// The answer is missing: Wrike may have applied the edits or not.
    pub fn mark_uncertain(&mut self, edits: &[EditId]) -> Result<()> {
        self.step(|tx| {
            for id in edits {
                tx.expect(*id, &[IntentState::Sending], IntentState::Uncertain)?;
                set_state(tx.conn, *id, IntentState::Uncertain)?;
            }
            Ok(())
        })
    }

    /// Wrike certainly did not apply the edits; try again, not before `next_at`.
    /// With `counted` false the attempt does not count, as after "slow down".
    pub fn requeue(
        &mut self,
        edits: &[EditId],
        next_at: Option<Timestamp>,
        counted: bool,
    ) -> Result<()> {
        self.step(|tx| {
            for id in edits {
                let from = [IntentState::Queued, IntentState::Sending, IntentState::Uncertain];
                let entry = tx.expect(*id, &from, IntentState::Queued)?;
                if entry.state != IntentState::Queued {
                    let sql = "UPDATE outbox SET answered = 0 WHERE seq = ?1";
                    run(tx.conn, sql, [id.0])?;
                    tx.requeue_entry(&entry)?;
                }
                run(
                    tx.conn,
                    "UPDATE outbox SET next_at = ?2, attempts = max(attempts - ?3, 0)
                     WHERE seq = ?1",
                    params![id.0, next_at.map(|t| t.as_second()), i64::from(!counted)],
                )?;
            }
            Ok(())
        })
    }

    /// Wrike has the edits. `confirmed` is its answer, or what a check afterward found. `asked` is
    /// the number of the request that brought the edits to Wrike, if this is the answer to it, and
    /// when that came.
    pub fn acknowledge(
        &mut self,
        edits: &[EditId],
        confirmed: &Confirmed,
        asked: Option<(RequestNo, Timestamp)>,
    ) -> Result<()> {
        self.step(|tx| {
            let mut done = Vec::new();
            for id in edits {
                let entry = entry(tx.conn, *id)?;
                // A list that showed our mark may have been faster than the answer.
                if entry.state != IntentState::Acknowledged {
                    let live = [IntentState::Queued, IntentState::Sending, IntentState::Uncertain];
                    done.push(tx.expect(*id, &live, IntentState::Acknowledged)?);
                }
            }
            for entry in &done {
                tx.assigned_by_us(entry)?;
            }
            let first = edits.first().map(|id| entry(tx.conn, *id)).transpose()?;
            let applied = match &first {
                Some(first) => tx.confirm(first, confirmed, asked.map(|(asked, _)| asked))?,
                None => Applied::Stored,
            };
            for entry in done {
                if let (Confirmed::Task(told), Some((_, at))) = (confirmed, asked) {
                    tx.note_answer(&entry, told, at)?;
                }
                tx.settle_acknowledged(&entry)?;
                tx.answered_by(&entry)?;
                if applied == Applied::Older {
                    // Someone changed the task after our write. Later edits were made on top of
                    // ours, so that they conflict if it was the same slot.
                    tx.expect_from(&entry, entry.id.0 + 1, &tx.wanted(&entry))?;
                    tx.now_seen(&entry, &tx.wanted(&entry))?;
                }
            }
            Ok(())
        })
    }

    /// Wrike itself says that an edit has deleted or restored a task. That says nothing if somebody
    /// else has changed the task since.
    fn note_answer(&self, entry: &Entry, told: &wire::Task, at: Timestamp) -> Result<()> {
        let sql = "UPDATE outbox SET answered = ?2 WHERE seq = ?1 AND slot = 'exists'
                   AND (SELECT updated FROM task_base WHERE lid = entity) = ?3";
        let updated = told.updated_date.map(|at| at.as_second());
        run(self.conn, sql, params![entry.id.0, at.as_second(), updated])?;
        let has_links = told.dependency_ids.as_ref().is_some_and(|links| !links.is_empty());
        match entry.edit {
            Edit::RestoreTask(task) if has_links => self.doubt_links(task.0),
            _ => Ok(()),
        }
    }

    /// The clock on the wall was set. The times of Wrike's answers keep their distance from now, or
    /// else hours would look like a moment. See [`crate::View::comeback`].
    pub fn move_answers(&mut self, by: SignedDuration) -> Result<()> {
        self.step(|tx| {
            // 0 is no time.
            let sql = "UPDATE outbox SET answered = max(answered + ?1, 1) WHERE answered > 0";
            run(tx.conn, sql, [by.as_secs()]).map(|_| ())
        })
    }

    /// The user has given a value once more while there was a question about the last time, and it
    /// has arrived. That is the answer. Long texts are kept, because the user can have written the
    /// new one without a thought of what is still in the question. The same goes for dates of
    /// several tasks at once: whoever moves a chain has not thought about each task in it.
    fn answered_by(&mut self, later: &Entry) -> Result<()> {
        let is_short = match later.slot {
            Slot::Title
            | Slot::Status
            | Slot::Importance
            | Slot::Schedule
            | Slot::Assignee(_)
            | Slot::Field(_) => true,
            Slot::Description
            | Slot::Exists
            | Slot::Folder(_)
            | Slot::Parent(_)
            | Slot::Place
            | Slot::Whole => false,
        };
        if !is_short || later.slot == Slot::Schedule && self.has_other_dates(later)? {
            return Ok(());
        }
        let (kind, lid) = later.entity.code();
        // What the engine sends again keeps its old batch, and is no new word of the user.
        let asked = entries(
            self.conn,
            "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.batch < ?3 AND o.state IN (3, 4)",
            [kind, lid, later.batch],
        )?;
        let is_long =
            |old: &Entry| matches!(&old.edit, Edit::SetField(_, _, Some(FieldValue::Text(_))));
        for old in asked.iter().filter(|old| old.slot == later.slot && !is_long(old)) {
            self.discard(old)?;
        }
        Ok(())
    }

    /// Whether the user gave other tasks new dates in the same action.
    fn has_other_dates(&self, entry: &Entry) -> Result<bool> {
        let (_, lid) = entry.entity.code();
        let same = entries(self.conn, "WHERE o.batch = ?1 AND o.entity <> ?2", [entry.batch, lid])?;
        Ok(same.iter().any(|other| other.slot == Slot::Schedule))
    }

    pub(crate) fn settle_acknowledged(&mut self, entry: &Entry) -> Result<()> {
        self.move_to(entry, IntentState::Acknowledged)?;
        let carried = self.carried(entry.id)?;
        if entry.creates() {
            // Changes made after the first request left were not part of it. If there was a second
            // one, nobody knows which of them arrived, so look at what is there.
            let late: Vec<&Entry> =
                carried.iter().filter(|e| Some(e.id.0) > entry.sent_upto).collect();
            for change in late.iter().rev() {
                let last = late.iter().rfind(|e| e.slot == change.slot).unwrap_or(change);
                if self.server_value(entry.entity, change.slot)? != self.wanted(last) {
                    self.requeue_entry(change)?;
                    match self.title_sent(entry, &carried, change)? {
                        Some(sent) => self.expect_from(change, change.id.0, &sent)?,
                        None => self.rebase(change, false)?,
                    }
                }
            }
        }
        if entry.slot == Slot::Exists {
            self.now_seen_whole(entry)?;
        } else {
            let server = self.server_value(entry.entity, entry.slot)?;
            self.now_seen(entry, &server)?;
        }
        self.rebase(entry, true)
    }

    /// The title that a create left with, if Wrike has one that came from somebody else. The user
    /// has not seen that one, so what they typed since must not count as made on top of it.
    fn title_sent(
        &mut self,
        create: &Entry,
        carried: &[Entry],
        change: &Entry,
    ) -> Result<Option<Value>> {
        let made = match &create.edit {
            Edit::CreateTask(new) => &new.title,
            Edit::CreateFolder(new) => &new.title,
            _ => return Ok(None),
        };
        if change.slot != Slot::Title {
            return Ok(None);
        }
        let made = Value::Text(made.clone());
        let titles = || carried.iter().filter(|e| e.slot == Slot::Title);
        let server = self.server_value(create.entity, Slot::Title)?;
        let is_there = |sent: &Value| match (sent, &server) {
            (Value::Text(sent), Value::Text(there)) => sent.trim() == there.trim(),
            _ => false,
        };
        if is_there(&made) || titles().any(|e| is_there(&self.wanted(e))) {
            return Ok(None);
        }
        let first = titles().rfind(|e| Some(e.id.0) <= create.sent_upto);
        Ok(Some(first.map_or(made, |e| self.wanted(e))))
    }

    /// Later edits of the same slot were made on top of this one. Now that it is settled, they
    /// build on what Wrike has, so that we never conflict with ourselves.
    pub(super) fn rebase(&mut self, settled: &Entry, after: bool) -> Result<()> {
        let server = self.server_value(settled.entity, settled.slot)?;
        let from = if after { settled.id.0 + 1 } else { settled.id.0 };
        self.expect_from(settled, from, &server)
    }

    /// Sets what the unsent and the unneeded edits of a slot from `from` on expect.
    pub(super) fn expect_from(&self, settled: &Entry, from: i64, expected: &Value) -> Result<()> {
        let expected = serde_json::to_string(expected)?;
        let (kind, lid) = settled.entity.code();
        run(
            self.conn,
            "UPDATE outbox SET expected = ?5
             WHERE entity_kind = ?1 AND entity = ?2 AND slot = ?3 AND seq >= ?4
               AND state IN (0, 6, 7)",
            params![kind, lid, settled.slot.key(), from, expected],
        )?;
        Ok(())
    }

    /// Takes edits out of the views and asks the user about them. New things stay visible.
    pub fn set_aside(&mut self, edits: &[EditId], trouble: &Trouble) -> Result<()> {
        self.step(|tx| {
            let problem = StoredProblem::from(trouble.clone());
            let to = problem.state();
            for id in edits {
                let live = [IntentState::Queued, IntentState::Sending, IntentState::Uncertain];
                let entry = tx.expect(*id, &live, to)?;
                run(
                    tx.conn,
                    "UPDATE outbox SET problem = ?2 WHERE seq = ?1",
                    params![id.0, serde_json::to_string(&problem)?],
                )?;
                tx.move_to(&entry, to)?;
                tx.undo_to_server(&entry)?;
                if let (Edit::DeleteTask(task), Trouble::Rejected(_)) = (&entry.edit, trouble)
                    && entry.sent_upto.is_some()
                {
                    // Most likely it was gone before, so somebody else deletes or restores it.
                    tx.doubt_links(task.0)?;
                }
                // In a conflict, the user does not know yet what is there instead. So later edits,
                // which were made on top of this one, still expect what it wanted. The same if
                // somebody else has changed it before anybody compared the two, as when Wrike did
                // not show the task for long.
                let server = tx.server_value(entry.entity, entry.slot)?;
                let is_known = entry.creates()
                    || entry.slot == Slot::Place
                    || [&entry.expected, &tx.wanted(&entry)].contains(&&server);
                if is_known && !matches!(trouble, Trouble::Conflict) {
                    tx.rebase(&entry, true)?;
                    tx.now_seen(&entry, &server)?;
                }
            }
            Ok(())
        })
    }

    /// The next edit of the slot was made while this one was shown, but its value never became
    /// true. Undoing the next one must therefore not return to it.
    fn undo_to_server(&mut self, dropped: &Entry) -> Result<()> {
        let (kind, lid) = dropped.entity.code();
        let next: Option<i64> = value(
            self.conn,
            "SELECT seq FROM outbox
             WHERE entity_kind = ?1 AND entity = ?2 AND slot = ?3 AND seq > ?4 AND state IN (0, 6)
             ORDER BY seq LIMIT 1",
            params![kind, lid, dropped.slot.key(), dropped.id.0],
        )?;
        if let Some(next) = next.filter(|_| !dropped.creates()) {
            self.return_to_server(EditId(next), dropped)?;
        }
        Ok(())
    }

    /// Lets an undo of `edit` go back to what Wrike has now in the slot of `like`.
    pub(super) fn return_to_server(&mut self, edit: EditId, like: &Entry) -> Result<()> {
        let server = match (self.server_value(like.entity, like.slot)?, &like.seen) {
            (Value::Place { rank, .. }, Value::Place { next, .. }) => {
                Value::Place { rank, next: *next }
            }
            (server, _) => server,
        };
        run(
            self.conn,
            "UPDATE outbox SET seen = ?2 WHERE seq = ?1",
            params![edit.0, serde_json::to_string(&server)?],
        )?;
        Ok(())
    }

    /// Carries out the user's decision about an edit that waits for them. A move from one folder to
    /// another is two edits but one thing for the user, so an answer to one half is for both.
    pub fn resolve(&mut self, edit: EditId, how: Resolution) -> Result<()> {
        self.step(|tx| {
            let waiting = [IntentState::Parked, IntentState::Failed];
            let entry = tx.expect(edit, &waiting, IntentState::Queued)?;
            let mut halves = tx.other_half(&entry)?;
            halves.push(entry);
            for entry in &halves {
                tx.decide(entry, how)?;
            }
            if how == Resolution::UseMine {
                // The user can have deleted the folder meanwhile, because it was empty.
                tx.check_places(&halves)?;
            }
            Ok(())
        })
    }

    pub(super) fn decide(&mut self, entry: &Entry, how: Resolution) -> Result<()> {
        // An answer about the other half can have settled it.
        if !crate::intent::entry(self.conn, entry.id)?.state.needs_attention() {
            return Ok(());
        }
        match how {
            Resolution::Discard if entry.creates() => {
                if let Entity::Folder(folder) = entry.entity {
                    self.empty_for_discard(entry, folder)?;
                }
                self.forget_cut(entry.entity)?;
                self.discard_new(entry.entity)
            }
            Resolution::Discard => self.discard(entry),
            Resolution::UseMine => {
                if let Edit::DeleteFolder(folder) = entry.edit
                    && !self.is_folder_deleted(folder)?
                {
                    // The user can have put something into it since.
                    self.check_folder(&entry.edit)?;
                }
                self.insist(entry.id)?;
                // The user wants a link that comes back, even if nobody knows who removed it. But
                // that it moves a task is only fine if the question said so.
                let returns = match entry.problem {
                    Some(StoredProblem::WouldMove(_)) => Returns::Anyway,
                    _ => Returns::Wanted,
                };
                let sql = "UPDATE outbox SET attempts = 0,
                             returns = iif(returns, max(returns, ?2), 0) WHERE seq = ?1";
                run(self.conn, sql, [entry.id.0, returns.code()])?;
                if matches!(
                    entry.problem,
                    Some(StoredProblem::TaskGone | StoredProblem::FolderGone)
                ) {
                    self.restore_for(entry)?;
                    // The question did not show what else has changed. If that matters, there is
                    // another one once the task is back.
                    return self.requeue_entry(entry);
                }
                if entry.problem != Some(StoredProblem::Conflict) && self.is_out_of_sight(entry)? {
                    return self.requeue_entry(entry);
                }
                let server = self.server_value(entry.entity, entry.slot)?;
                self.set_expected(entry.id, &server)?;
                if !entry.creates() && !matches!(server, Value::Link(None) | Value::Comment(None)) {
                    // The user has now seen it, and it is what the edit replaces.
                    self.return_to_server(entry.id, entry)?;
                }
                self.note_seen(entry)?;
                self.requeue_entry(entry)
            }
        }
    }

    /// Gives up something new, with everything that was done to it.
    pub(super) fn discard_new(&mut self, entity: Entity) -> Result<()> {
        // Giving up a move can bring back an earlier one.
        loop {
            let others = self.dependents(entity, None)?;
            if others.is_empty() {
                return Ok(());
            }
            for other in others {
                self.discard(&other)?;
            }
        }
    }

    /// Whether an edit changes something that is deleted in Wrike. Then only a question about a
    /// conflict shows what is there.
    fn is_out_of_sight(&self, entry: &Entry) -> Result<bool> {
        let (_, lid) = entry.entity.code();
        let sql = match entry.entity {
            Entity::Task(_) => "SELECT 1 FROM task_base WHERE lid = ?1 AND state IN (?2, ?3)",
            Entity::Folder(_) => "SELECT 1 FROM folder WHERE lid = ?1 AND state IN (?2, ?3)",
            _ => return Ok(false),
        };
        Ok(entry.slot != Slot::Exists && exists(self.conn, sql, [lid, IN_BIN, GONE])?)
    }

    /// Gives up the moves that a new folder was made for. If anything else is in it, the folder has
    /// to stay, and nothing is given up.
    fn empty_for_discard(&mut self, create: &Entry, folder: FolderId) -> Result<()> {
        for entry in self.dependents(create.entity, None)? {
            if entry.batch == create.batch
                && matches!(entry.edit, Edit::AddFolder(..) | Edit::RemoveFolder(..))
                && crate::intent::entry(self.conn, entry.id)?.state.is_unsent()
            {
                self.discard(&entry)?;
            }
        }
        self.settle()?;
        // The user can have deleted it already, before Wrike answered.
        if !self.is_folder_deleted(folder)? {
            self.check_folder(&Edit::DeleteFolder(folder))?;
        }
        self.let_go(create.entity)
    }

    pub(super) fn discard(&mut self, entry: &Entry) -> Result<()> {
        self.move_to(entry, IntentState::Discarded)?;
        self.keep_old_place(entry)?;
        if entry.problem.is_none() {
            self.rebase(entry, true)?;
        }
        // Otherwise the user has answered for this edit only. What Wrike has now may be the very
        // thing that they want to keep, so a later edit must not take it for approved.
        self.undo_to_server(entry)?;
        let server = self.server_value(entry.entity, entry.slot)?;
        self.now_seen(entry, &server)
    }

    /// The user wants an edit on a task, or in a folder, that is in the recycle bin: bring that back
    /// first.
    pub(super) fn restore_for(&mut self, entry: &Entry) -> Result<()> {
        for task in column::<i64>(
            self.conn,
            "SELECT lid FROM outbox_target WHERE seq = ?1 AND kind = 0",
            [entry.id.0],
        )? {
            let state = value(self.conn, "SELECT state FROM task_base WHERE lid = ?1", [task])?;
            match state {
                Some(PRESENT) => {}
                // It is still to be made.
                _ if self.own_create(Entity::Task(TaskId(task)))?.is_some() => {}
                Some(IN_BIN) => {
                    let batch =
                        value(self.conn, "SELECT batch FROM outbox WHERE seq = ?1", [entry.id.0])?;
                    let batch = batch.ok_or(StoreError::NotFound)?;
                    self.push(&Edit::RestoreTask(TaskId(task)), batch, entry.created, None, None)?;
                }
                _ => return invalid("The task was erased in Wrike and cannot be brought back."),
            }
        }
        let mut folders = column::<i64>(
            self.conn,
            "SELECT lid FROM outbox_target WHERE seq = ?1 AND kind = 4",
            [entry.id.0],
        )?;
        folders.extend(entry.edit.folder().map(|folder| folder.0));
        for folder in folders {
            let state = value(self.conn, "SELECT state FROM folder WHERE lid = ?1", [folder])?;
            // One that is gone only here, because the user deletes it, needs nothing.
            if state == Some(IN_BIN) {
                let edit = Edit::RestoreFolder(FolderId(folder));
                self.push(&edit, entry.batch, entry.created, None, None)?;
            } else if state == Some(GONE) {
                return invalid("The folder was erased in Wrike and cannot be brought back.");
            }
        }
        Ok(())
    }

    pub(super) fn expect(
        &self,
        id: EditId,
        from: &[IntentState],
        to: IntentState,
    ) -> Result<Entry> {
        let entry = entry(self.conn, id)?;
        if from.contains(&entry.state) {
            Ok(entry)
        } else {
            Err(StoreError::WrongState { edit: id, from: entry.state.name(), to: to.name() })
        }
    }
}
