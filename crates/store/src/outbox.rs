//! Accepting, combining, undoing and settling the user's edits.

use jiff::Timestamp;
use model::replay;
use model::{
    AttachmentId, CommentId, Edit, EditBatch, EditId, FieldValue, LinkId, NewTask, Receipt,
    Resolution, Side, TaskId, UndoToken,
};
use rusqlite::params;

use crate::apply::{Applied, Confirmed};
use crate::error::{Result, StoreError, invalid};
use crate::intent::{
    Entity, Entry, IntentState, Slot, StoredProblem, Value, creates, entries, entry, inverse,
    set_state, target, unsettled_of,
};
use crate::project::{IN_BIN, PRESENT};
use crate::record::{self, Record, column, exists, run, value};
use crate::tx::{Tx, descendants};

/// Why an edit has to wait for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Wrike has something else than the user saw, and something else than the user wants.
    Conflict,
    /// The task is in the recycle bin or gone.
    TaskGone,
    /// Wrike refused the edit. The text explains why, for the user.
    Rejected(String),
    /// A comment that may or may not have arrived.
    MaybeSent,
}

impl From<Trouble> for StoredProblem {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::Conflict => Self::Conflict,
            Trouble::TaskGone => Self::TaskGone,
            Trouble::Rejected(message) => Self::Rejected(message),
            Trouble::MaybeSent => Self::MaybeSent,
        }
    }
}

/// What an edit names besides the thing it changes.
struct Subject {
    entity: Entity,
    /// Tasks that show the edit as theirs.
    own: Vec<TaskId>,
    /// Other things that must exist on the server before the edit can be sent.
    needs: Vec<Entity>,
}

impl Tx<'_> {
    /// Stores the edits of one user action. Views show them once the write is done.
    pub fn enqueue(&mut self, batch: &EditBatch, now: Timestamp) -> Result<Receipt> {
        self.step(|tx| {
            let id = tx.new_batch(&batch.label, now)?;
            let mut created = Vec::new();
            for edit in &batch.edits {
                if let Some(task) = tx.push(edit, id, now, None, None)? {
                    created.push(task);
                }
            }
            Ok(Receipt { undo: UndoToken(id), created })
        })
    }

    fn new_batch(&self, label: &str, now: Timestamp) -> Result<i64> {
        let created = now.as_second();
        run(
            self.conn,
            "INSERT INTO batch(label, created) VALUES (?1, ?2)",
            params![label, created],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Adds one edit. `entity` is given when an undone create returns under its old id, and
    /// `expected` when an undo must only go through if our own value is still there.
    fn push(
        &mut self,
        edit: &Edit,
        batch: i64,
        now: Timestamp,
        entity: Option<Entity>,
        expected: Option<Value>,
    ) -> Result<Option<TaskId>> {
        let new = self.insert(edit, batch, now, entity, expected)?;
        if new.seen == self.wanted(&new) {
            // Nothing to do. An edit that waits already does it, or Wrike has it.
            set_state(self.conn, new.id, IntentState::Void)?;
        } else {
            self.combine(&new)?;
        }
        self.touch(&new)?;
        Ok(match (&new.edit, new.entity) {
            (Edit::CreateTask(_), Entity::Task(task)) => Some(task),
            _ => None,
        })
    }

    /// Writes one edit into the outbox, without looking at the ones that wait there.
    fn insert(
        &mut self,
        edit: &Edit,
        batch: i64,
        now: Timestamp,
        entity: Option<Entity>,
        expected: Option<Value>,
    ) -> Result<Entry> {
        self.settle()?;
        let edit = tidy(edit);
        replay::check(&edit)?;
        let subject = self.subject(&edit, entity)?;
        let (rank, status) = self.provisional(&edit)?;
        let slot = target(&edit, None).0;
        let seen = self.shown_value(subject.entity, slot)?;
        let (kind, lid) = subject.entity.code();
        run(
            self.conn,
            "INSERT INTO outbox(batch, entity_kind, entity, slot, edit, seen, expected, rank,
               status, state, created)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
            params![
                batch,
                kind,
                lid,
                slot.key(),
                serde_json::to_string(&edit)?,
                serde_json::to_string(&seen)?,
                serde_json::to_string(expected.as_ref().unwrap_or(&seen))?,
                rank,
                status.map(|s| s.0),
                now.as_second(),
            ],
        )?;
        let id = EditId(self.conn.last_insert_rowid());
        let targets = subject
            .own
            .iter()
            .map(|task| (Entity::Task(*task), true))
            .chain(subject.needs.iter().map(|entity| (*entity, false)));
        for (entity, own) in targets {
            let (kind, lid) = entity.code();
            run(
                self.conn,
                "INSERT OR IGNORE INTO outbox_target(kind, lid, seq, own) VALUES (?1, ?2, ?3, ?4)",
                params![kind, lid, id.0, own],
            )?;
        }
        entry(self.conn, id)
    }

    /// Checks that everything the edit names is there, and gives new things their id.
    fn subject(&mut self, edit: &Edit, entity: Option<Entity>) -> Result<Subject> {
        let mut own = Vec::new();
        let mut needs = Vec::new();
        let entity = match edit {
            Edit::CreateTask(new) => {
                if let Some(parent) = new.parent {
                    self.need_task(parent)?;
                    needs.push(Entity::Task(parent));
                }
                let id = self.new_entity(entity, Entity::Task(TaskId(0)))?;
                if let Entity::Task(task) = id {
                    own.push(task);
                }
                id
            }
            Edit::RestoreTask(task) => {
                let known = "SELECT 1 FROM task_base WHERE lid = ?1 AND state IN (1, 2)";
                if !exists(self.conn, known, [task.0])? && self.own_create(*task)?.is_none() {
                    return Err(StoreError::NotFound);
                }
                own.push(*task);
                Entity::Task(*task)
            }
            Edit::AddLink { predecessor, successor, kind, .. } => {
                let ends = (self.need_task(*predecessor)?, self.need_task(*successor)?);
                let sql = format!("SELECT {} FROM link l", record::LINK_COLUMNS);
                let links = record::collect(self.conn, &sql, [], record::read_link)?;
                replay::check_link(&links, &ends.0.task, &ends.1.task, *kind)?;
                own.extend([*predecessor, *successor]);
                self.new_entity(entity, Entity::Link(LinkId(0)))?
            }
            Edit::ChangeLink { link, .. } | Edit::RemoveLink(link) => {
                let found = record::link(self.conn, link.0)?.ok_or(StoreError::NotFound)?;
                own.extend([found.predecessor, found.successor]);
                Entity::Link(*link)
            }
            Edit::AddComment { task, reply_to, .. } => {
                self.need_task(*task)?;
                own.push(*task);
                if let Some(root) = reply_to {
                    record::comment(self.conn, root.0)?.ok_or(StoreError::NotFound)?;
                    needs.push(Entity::Comment(*root));
                }
                self.new_entity(entity, Entity::Comment(CommentId(0)))?
            }
            Edit::ChangeComment { comment, .. } | Edit::DeleteComment(comment) => {
                let (task, _) =
                    record::comment(self.conn, comment.0)?.ok_or(StoreError::NotFound)?;
                own.push(task);
                Entity::Comment(*comment)
            }
            Edit::AddAttachment { task, .. } => {
                self.need_task(*task)?;
                own.push(*task);
                self.new_entity(entity, Entity::Attachment(AttachmentId(0)))?
            }
            Edit::DeleteTask(task)
            | Edit::SetTitle(task, _)
            | Edit::SetStatus(task, _)
            | Edit::SetImportance(task, _)
            | Edit::SetSchedule(task, _)
            | Edit::SetField(task, ..)
            | Edit::SetDescription(task, _)
            | Edit::AddAssignee(task, _)
            | Edit::RemoveAssignee(task, _)
            | Edit::AddFolder(task, _)
            | Edit::RemoveFolder(task, _)
            | Edit::RemoveParent(task, _)
            | Edit::AddParent(task, _)
            | Edit::MoveNextTo { task, .. } => {
                self.need_task(*task)?;
                match edit {
                    Edit::SetField(_, field, _) => {
                        if self.catalog()?.fields.get(field).is_none_or(|f| f.read_only) {
                            return invalid("This field can only be edited in Wrike.");
                        }
                    }
                    Edit::AddParent(_, parent) => {
                        self.need_task(*parent)?;
                        if descendants(self.conn, [task.0])?.contains(&parent.0) {
                            return invalid("A task cannot be moved below its own subtask.");
                        }
                        needs.push(Entity::Task(*parent));
                    }
                    Edit::RemoveParent(_, parent) => needs.push(Entity::Task(*parent)),
                    Edit::MoveNextTo { anchor, .. } => {
                        self.need_task(*anchor)?;
                        needs.push(Entity::Task(*anchor));
                    }
                    _ => {}
                }
                own.push(*task);
                Entity::Task(*task)
            }
        };
        Ok(Subject { entity, own, needs })
    }

    /// The edit that creates this task, as long as Wrike has not confirmed it. If the task was
    /// deleted before that, the create is replaced by the delete.
    fn own_create(&self, task: TaskId) -> Result<Option<Entry>> {
        let sql = "WHERE o.entity_kind = 0 AND o.entity = ?1 AND o.state IN (0, 1, 2, 3, 4, 6)";
        Ok(entries(self.conn, sql, [task.0])?.into_iter().rfind(Entry::creates))
    }

    fn need_task(&self, task: TaskId) -> Result<Record> {
        record::record(self.conn, task.0)?.ok_or(StoreError::NotFound)
    }

    fn new_entity(&self, given: Option<Entity>, kind: Entity) -> Result<Entity> {
        if let Some(given) = given {
            return Ok(given);
        }
        run(self.conn, &format!("INSERT INTO {}(remote_id) VALUES (NULL)", kind.table()), [])?;
        Entity::from_code(kind.code().0, self.conn.last_insert_rowid())
    }

    /// What only Wrike can decide, guessed for display: the place of a moved or new task and the
    /// status of a new one.
    fn provisional(&self, edit: &Edit) -> Result<(Option<String>, Option<model::StatusId>)> {
        match edit {
            Edit::MoveNextTo { task, anchor, side } => {
                let rank = self.need_task(*anchor)?.task.rank;
                let sql = match side {
                    Side::Above => {
                        "SELECT rank FROM task WHERE rank > ?1 AND lid != ?2 ORDER BY rank LIMIT 1"
                    }
                    Side::Below => {
                        "SELECT rank FROM task WHERE rank < ?1 AND lid != ?2
                         ORDER BY rank DESC LIMIT 1"
                    }
                };
                let other: Option<String> = value(self.conn, sql, params![rank, task.0])?;
                let place = match side {
                    Side::Above => replay::rank_between(other.as_deref(), Some(&rank)),
                    Side::Below => replay::rank_between(Some(&rank), other.as_deref()),
                };
                Ok((Some(place), None))
            }
            Edit::CreateTask(NewTask { status, folder, parent, .. }) => {
                let top: Option<String> =
                    value(self.conn, "SELECT rank FROM task ORDER BY rank DESC LIMIT 1", [])?;
                let catalog = self.catalog()?;
                let status = match (status, folder, parent) {
                    (Some(status), ..) => Some(*status),
                    (None, Some(folder), _) => catalog.default_status(catalog.workflow_of(*folder)),
                    (None, None, Some(parent)) => {
                        let parent = self.need_task(*parent)?.task.status;
                        let workflow = catalog.statuses.get(&parent).map(|s| s.workflow);
                        catalog.default_status(workflow)
                    }
                    (None, None, None) => None,
                };
                Ok((Some(replay::rank_between(None, top.as_deref())), status))
            }
            _ => Ok((None, None)),
        }
    }

    /// The value of a slot as views show it.
    fn shown_value(&self, entity: Entity, slot: Slot) -> Result<Value> {
        match entity {
            Entity::Task(id) => {
                let record = record::record(self.conn, id.0)?;
                let mut found = task_value(slot, record.as_ref());
                if let Value::Place { rank, next } = &mut found {
                    *next = self.neighbor(id, rank)?;
                }
                Ok(found)
            }
            Entity::Link(id) => {
                Ok(Value::Link(record::link(self.conn, id.0)?.map(|l| (l.kind, l.lag))))
            }
            Entity::Comment(id) => {
                Ok(Value::Comment(record::comment(self.conn, id.0)?.map(|(_, c)| c.markup)))
            }
            Entity::Attachment(id) => {
                Ok(Value::Exists(record::attachment(self.conn, id.0)?.is_some()))
            }
        }
    }

    /// The value of a slot in Wrike, as far as we know. A task in the recycle bin does not count
    /// as there, but keeps its values, because they are what a restore brings back.
    pub(crate) fn server_value(&mut self, entity: Entity, slot: Slot) -> Result<Value> {
        match entity {
            Entity::Task(id) => {
                let base = self.base_record(id.0)?;
                let base = base.filter(|(_, visible)| *visible || slot != Slot::Exists);
                Ok(task_value(slot, base.map(|(r, _)| r).as_ref()))
            }
            Entity::Link(id) => Ok(Value::Link(self.base_link(id.0)?.map(|l| (l.kind, l.lag)))),
            Entity::Comment(id) => {
                Ok(Value::Comment(self.base_comment(id.0)?.map(|(_, c)| c.markup)))
            }
            Entity::Attachment(id) => {
                let sql = "SELECT 1 FROM attachment_base WHERE lid = ?1 AND state = 1";
                Ok(Value::Exists(exists(self.conn, sql, [id.0])?))
            }
        }
    }

    /// A task directly below or above, and the side of it on which `task` is now.
    fn neighbor(&self, task: TaskId, rank: &str) -> Result<Option<(TaskId, Side)>> {
        let below = value(
            self.conn,
            "SELECT lid FROM task WHERE rank < ?1 AND lid != ?2 ORDER BY rank DESC LIMIT 1",
            params![rank, task.0],
        )?;
        if let Some(id) = below {
            return Ok(Some((TaskId(id), Side::Above)));
        }
        let above = value(
            self.conn,
            "SELECT lid FROM task WHERE rank > ?1 AND lid != ?2 ORDER BY rank LIMIT 1",
            params![rank, task.0],
        )?;
        Ok(above.map(|id| (TaskId(id), Side::Below)))
    }

    /// Marks everything whose appearance depends on an edit.
    pub(crate) fn touch(&mut self, entry: &Entry) -> Result<()> {
        match entry.entity {
            Entity::Task(id) => _ = self.work.tasks.insert(id.0),
            Entity::Link(id) => _ = self.work.links.insert(id.0),
            Entity::Comment(id) => _ = self.work.comments.insert(id.0),
            Entity::Attachment(id) => _ = self.work.attachments.insert(id.0),
        }
        self.work.tasks.extend(column::<i64>(
            self.conn,
            "SELECT lid FROM outbox_target WHERE seq = ?1 AND kind = 0 AND own = 1",
            [entry.id.0],
        )?);
        Ok(())
    }

    fn move_to(&mut self, entry: &Entry, state: IntentState) -> Result<()> {
        set_state(self.conn, entry.id, state)?;
        self.touch(entry)
    }

    /// `later` takes over the effect of `entry`.
    fn replace(&mut self, entry: &Entry, later: EditId) -> Result<()> {
        run(
            self.conn,
            "UPDATE outbox SET state = 6, replaced_by = ?2 WHERE seq = ?1",
            [entry.id.0, later.0],
        )?;
        self.touch(entry)
    }

    /// Combines a queued edit with the ones that wait before it.
    fn combine(&mut self, new: &Entry) -> Result<()> {
        if let Edit::RestoreTask(task) = new.edit
            && let Some(create) = self.own_create(task)?
            && let Some(delete) = create.replaced_by
        {
            // Wrike never heard of the task. Everything the delete had swallowed comes back.
            run(
                self.conn,
                "UPDATE outbox SET state = 7, replaced_by = ?2 WHERE seq = ?1",
                [new.id.0, delete.0],
            )?;
            for entry in self.carried(delete)? {
                self.bring_back(&entry)?;
            }
            return self.touch(new);
        }
        let waiting = unsettled_of(self.conn, new.entity)?;
        let earlier = |e: &&Entry| e.id < new.id;
        let create = waiting.iter().filter(earlier).find(|e| e.creates() && e.state.is_unsent());
        let removes =
            matches!(new.edit, Edit::DeleteTask(_) | Edit::RemoveLink(_) | Edit::DeleteComment(_));
        if let Some(create) = create {
            if removes {
                // Wrike never hears of it.
                self.swallow(new.entity, new.id)?;
                return self.move_to(new, IntentState::Void);
            }
            if new.slot == create.slot || new.slot.fits_new_task() {
                return self.replace(new, create.id);
            }
        }
        let same: Vec<&Entry> =
            waiting.iter().filter(earlier).filter(|e| e.slot == new.slot).collect();
        let last = same.iter().rev().find(|e| e.state == IntentState::Queued);
        if let Some(last) = last {
            self.replace(last, new.id)?;
            run(
                self.conn,
                "UPDATE outbox SET expected = ?2 WHERE seq = ?1",
                params![new.id.0, serde_json::to_string(&last.expected)?],
            )?;
        }
        // Back to what Wrike has, and no request is on its way that would change it.
        // A create on its way sets every slot.
        let in_flight = |e: &&Entry| {
            matches!(e.state, IntentState::Sending | IntentState::Uncertain)
                && (e.slot == new.slot || e.creates())
        };
        let unneeded = if waiting.iter().filter(earlier).any(|e| in_flight(&e)) {
            // Or back to what the request on its way sets.
            last.is_some_and(|last| last.expected == self.wanted(new))
        } else {
            !creates(&new.edit) && self.server_value(new.entity, new.slot)? == self.wanted(new)
        };
        if unneeded {
            return self.move_to(new, IntentState::Void);
        }
        Ok(())
    }

    fn wanted(&self, entry: &Entry) -> Value {
        target(&entry.edit, entry.rank.as_deref()).1
    }

    /// Unsent edits that make no sense without `entity`, which was never sent either.
    fn dependents(&self, entity: Entity) -> Result<Vec<Entry>> {
        let mut open = vec![entity];
        let mut found: Vec<Entry> = Vec::new();
        while let Some(entity) = open.pop() {
            let (kind, lid) = entity.code();
            let named = entries(
                self.conn,
                "WHERE o.state <= 4 AND ((o.entity_kind = ?1 AND o.entity = ?2) OR o.seq IN
                   (SELECT seq FROM outbox_target WHERE kind = ?1 AND lid = ?2))",
                (kind, lid),
            )?;
            for entry in named {
                if entry.state.is_unsent() && !found.iter().any(|e| e.id == entry.id) {
                    if entry.creates() && entry.entity != entity {
                        open.push(entry.entity);
                    }
                    found.push(entry);
                }
            }
        }
        found.sort_by_key(|e| e.id);
        Ok(found)
    }

    /// `into` takes over everything that is about a thing Wrike never heard of.
    fn swallow(&mut self, entity: Entity, into: EditId) -> Result<()> {
        for entry in self.dependents(entity)? {
            if entry.id != into {
                self.replace(&entry, into)?;
            }
        }
        Ok(())
    }

    /// Reverts a batch. Unsent edits vanish, others are reversed by new edits.
    /// The returned token undoes the undo.
    pub fn undo(&mut self, token: UndoToken, now: Timestamp) -> Result<Receipt> {
        self.step(|tx| {
            let row = record::collect(
                tx.conn,
                "SELECT label, undone_by IS NOT NULL FROM batch WHERE id = ?1",
                [token.0],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )?;
            let (label, undone) = row.into_iter().next().ok_or(StoreError::NotFound)?;
            if undone {
                return invalid("This change was already undone.");
            }
            let batch = tx.new_batch(&label, now)?;
            run(tx.conn, "UPDATE batch SET undone_by = ?2 WHERE id = ?1", [token.0, batch])?;

            let mut made = entries(tx.conn, "WHERE o.batch = ?1", [token.0])?;
            while let Some(old) = made.pop() {
                // An earlier step may have changed it.
                tx.take_back(&entry(tx.conn, old.id)?, batch, now)?;
            }
            let mut created = Vec::new();
            for old in entries(tx.conn, "WHERE o.canceled_by = ?1", [token.0])? {
                let entity = old.creates().then_some(old.entity);
                created.extend(tx.push(&old.edit, batch, now, entity, None)?);
            }
            Ok(Receipt { undo: UndoToken(batch), created })
        })
    }

    fn take_back(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<()> {
        match entry.state {
            IntentState::Canceled | IntentState::Discarded => Ok(()),
            IntentState::Queued | IntentState::Parked | IntentState::Failed => {
                if entry.creates() {
                    for other in self.dependents(entry.entity)? {
                        self.cancel(&other, batch)?;
                    }
                } else {
                    self.cancel(entry, batch)?;
                }
                Ok(())
            }
            IntentState::Void => match (&entry.edit, entry.replaced_by) {
                // It brought back a task that Wrike did not know. Put that away again.
                (Edit::RestoreTask(task), Some(delete)) => {
                    match self.own_create(*task)?.filter(|e| e.state.is_unsent()) {
                        Some(create) => {
                            self.swallow(create.entity, delete)?;
                            self.cancel(entry, batch)
                        }
                        None => self.reverse(entry, batch, now),
                    }
                }
                _ => self.cancel(entry, batch),
            },
            IntentState::Replaced => {
                let mut carrier = self.carrier(entry)?;
                let direct = carrier.id;
                while carrier.state == IntentState::Replaced {
                    carrier = self.carrier(&carrier)?;
                }
                // An earlier request may have had this edit, and may still arrive.
                let was_sent = carrier.creates() && Some(entry.id.0) <= carrier.sent_upto;
                match carrier.state {
                    IntentState::Sending | IntentState::Uncertain | IntentState::Acknowledged => {
                        self.reverse(entry, batch, now)
                    }
                    IntentState::Queued | IntentState::Parked | IntentState::Failed if was_sent => {
                        self.reverse(entry, batch, now)
                    }
                    _ => {
                        // The edit that took over now also replaces what this one had replaced.
                        run(
                            self.conn,
                            "UPDATE outbox SET replaced_by = ?2 WHERE replaced_by = ?1",
                            [entry.id.0, direct.0],
                        )?;
                        run(
                            self.conn,
                            "UPDATE outbox SET seen = ?2 WHERE seq = ?1 AND entity_kind = ?3
                               AND entity = ?4 AND slot = ?5",
                            params![
                                direct.0,
                                serde_json::to_string(&entry.seen)?,
                                entry.entity.code().0,
                                entry.entity.code().1,
                                entry.slot.key()
                            ],
                        )?;
                        run(
                            self.conn,
                            "UPDATE outbox SET state = 8, canceled_by = ?2, replaced_by = NULL
                             WHERE seq = ?1",
                            [entry.id.0, batch],
                        )?;
                        self.touch(entry)?;
                        self.touch(&carrier)
                    }
                }
            }
            IntentState::Sending | IntentState::Uncertain | IntentState::Acknowledged => {
                self.reverse(entry, batch, now)
            }
        }
    }

    fn carrier(&self, entry: &Entry) -> Result<Entry> {
        let id = entry.replaced_by.ok_or_else(|| {
            StoreError::Damaged(format!("edit {} was replaced by nothing", entry.id.0))
        })?;
        crate::intent::entry(self.conn, id)
    }

    /// The edits that this one replaced.
    fn carried(&self, by: EditId) -> Result<Vec<Entry>> {
        entries(self.conn, "WHERE o.replaced_by = ?1 AND o.state = 6", [by.0])
    }

    /// Takes an unsent edit out, and brings back what it had replaced.
    fn cancel(&mut self, entry: &Entry, batch: i64) -> Result<()> {
        let carried = self.carried(entry.id)?;
        run(
            self.conn,
            "UPDATE outbox SET state = 8, canceled_by = ?2 WHERE seq = ?1",
            [entry.id.0, batch],
        )?;
        self.touch(entry)?;
        for other in carried {
            if entry.creates() {
                // It traveled with the create, so it goes with it.
                self.cancel(&other, batch)?;
            } else {
                self.bring_back(&other)?;
            }
        }
        Ok(())
    }

    /// Undoes [`Self::replace`]. An edit that waited for the user's decision still does: above
    /// all, a comment that may have arrived must not be sent again unasked.
    fn bring_back(&mut self, entry: &Entry) -> Result<()> {
        let Some(problem) = &entry.problem else { return self.requeue_entry(entry) };
        run(
            self.conn,
            "UPDATE outbox SET state = ?2, replaced_by = NULL WHERE seq = ?1",
            params![entry.id.0, problem.state().code()],
        )?;
        self.touch(entry)
    }

    /// Puts an edit back in line, combined with what was queued after it.
    fn requeue_entry(&mut self, entry: &Entry) -> Result<()> {
        run(
            self.conn,
            "UPDATE outbox SET state = 0, replaced_by = NULL, problem = NULL WHERE seq = ?1",
            [entry.id.0],
        )?;
        self.touch(entry)?;
        let entry = crate::intent::entry(self.conn, entry.id)?;
        // Later edits first looked at a world without this one, so they look again.
        for later in unsettled_of(self.conn, entry.entity)? {
            if later.id > entry.id && later.state == IntentState::Queued {
                self.combine(&later)?;
            }
        }
        Ok(())
    }

    fn reverse(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<()> {
        self.settle()?;
        if same_value(&entry.seen, &self.wanted(entry)) {
            // What it was made on top of was undone already.
            return Ok(());
        }
        if self.reverse_below(entry, batch, now)? {
            return Ok(());
        }
        let mut entry = entry.clone();
        if let Value::Place { rank, next: Some((anchor, _)) } = &entry.seen
            && record::record(self.conn, anchor.0)?.is_none()
        {
            // The neighbor is gone, but others are still where it was.
            let Entity::Task(task) = entry.entity else { return Ok(()) };
            let Some(next) = self.neighbor(task, rank)? else { return Ok(()) };
            entry.seen = Value::Place { rank: rank.clone(), next: Some(next) };
        }
        let entry = &entry;
        let edit = inverse(entry)?;
        let expected = match self.wanted(entry) {
            // Restoring a deleted task expects it to be deleted, and so on.
            wanted @ Value::Exists(_) => wanted,
            Value::Place { .. } => self.shown_value(entry.entity, entry.slot)?,
            wanted => wanted,
        };
        match self.push(&edit, batch, now, None, Some(expected)) {
            // What it changed is gone, so there is nothing left to reverse.
            Err(StoreError::NotFound) => Ok(()),
            other => other.map(|_| ()),
        }
    }

    /// Reverses a sent edit without touching a later one of the same slot, which stays. Undoing
    /// that one as well then goes back to before both. Returns false if there is no later one.
    fn reverse_below(&mut self, entry: &Entry, batch: i64, now: Timestamp) -> Result<bool> {
        if entry.creates() {
            return Ok(false);
        }
        let wanted = self.wanted(entry);
        let shown = self.shown_value(entry.entity, entry.slot)?;
        if same_value(&shown, &wanted) {
            return Ok(false);
        }
        let (kind, lid) = entry.entity.code();
        let mut later = entries(
            self.conn,
            "WHERE o.entity_kind = ?1 AND o.entity = ?2 AND o.slot = ?3
               AND o.state IN (0, 1, 2, 5, 6) AND o.batch != ?5
               AND o.batch != (SELECT batch FROM outbox WHERE seq = ?4)
               AND (o.seq > ?4 OR o.seq = (SELECT replaced_by FROM outbox WHERE seq = ?4))",
            params![kind, lid, entry.slot.key(), entry.id.0, batch],
        )?;
        if !later.iter().any(|e| same_value(&self.wanted(e), &shown)) {
            // Someone else changed it, or nobody did.
            return Ok(false);
        }
        // The one that was made on top of this edit.
        let next = later.iter().rposition(|e| same_value(&e.seen, &wanted)).unwrap_or(0);
        let next = later.swap_remove(next);
        run(
            self.conn,
            "UPDATE outbox SET seen = ?2 WHERE seq = ?1",
            params![next.id.0, serde_json::to_string(&entry.seen)?],
        )?;
        let mut carrier = next.clone();
        while carrier.state == IntentState::Replaced {
            carrier = self.carrier(&carrier)?;
        }
        if carrier.state == IntentState::Acknowledged {
            return Ok(true);
        }
        // If the later edit is taken back before it is sent, the reversal has to come forward.
        let below = self.insert(&inverse(entry)?, batch, now, None, Some(wanted.clone()))?;
        run(
            self.conn,
            "UPDATE outbox SET seen = ?2 WHERE seq = ?1",
            params![below.id.0, serde_json::to_string(&wanted)?],
        )?;
        run(
            self.conn,
            "UPDATE outbox SET replaced_by = ?2
             WHERE replaced_by = ?1 AND batch = ?3 AND slot = ?4 AND state = 6",
            params![next.id.0, below.id.0, batch, entry.slot.key()],
        )?;
        self.replace(&below, next.id)?;
        Ok(true)
    }

    /// Records that a request with these edits is about to leave. Commit this before sending.
    pub fn mark_sending(&mut self, edits: &[EditId]) -> Result<()> {
        self.step(|tx| {
            for id in edits {
                tx.expect(*id, &[IntentState::Queued], IntentState::Sending)?;
                run(
                    tx.conn,
                    "UPDATE outbox SET state = 1, attempts = attempts + 1, next_at = NULL,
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
                run(
                    tx.conn,
                    "UPDATE outbox SET next_at = ?2, attempts = max(attempts - ?3, 0)
                     WHERE seq = ?1",
                    params![id.0, next_at.map(|t| t.as_second()), i64::from(!counted)],
                )?;
                if entry.state != IntentState::Queued {
                    tx.requeue_entry(&entry)?;
                }
            }
            Ok(())
        })
    }

    /// Wrike has the edits. `confirmed` is its answer, or what a check afterward found.
    pub fn acknowledge(&mut self, edits: &[EditId], confirmed: &Confirmed) -> Result<()> {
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
            let first = edits.first().map(|id| entry(tx.conn, *id)).transpose()?;
            let applied = match &first {
                Some(first) => tx.confirm(first, confirmed)?,
                None => Applied::Stored,
            };
            for entry in done {
                tx.settle_acknowledged(&entry)?;
                if applied == Applied::Older {
                    // Someone changed the task after our write. Later edits were made on top of
                    // ours, so that they conflict if it was the same slot.
                    tx.expect_from(&entry, entry.id.0 + 1, &tx.wanted(&entry))?;
                }
            }
            Ok(())
        })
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
                    self.rebase(change, false)?;
                }
            }
        }
        self.rebase(entry, true)
    }

    /// Later edits of the same slot were made on top of this one. Now that it is settled, they
    /// build on what Wrike has, so that we never conflict with ourselves.
    fn rebase(&mut self, settled: &Entry, after: bool) -> Result<()> {
        let server = self.server_value(settled.entity, settled.slot)?;
        let from = if after { settled.id.0 + 1 } else { settled.id.0 };
        self.expect_from(settled, from, &server)
    }

    /// Sets what the unsent edits of a slot from `from` on expect.
    fn expect_from(&self, settled: &Entry, from: i64, expected: &Value) -> Result<()> {
        let expected = serde_json::to_string(expected)?;
        let (kind, lid) = settled.entity.code();
        run(
            self.conn,
            "UPDATE outbox SET expected = ?5
             WHERE entity_kind = ?1 AND entity = ?2 AND slot = ?3 AND seq >= ?4 AND state IN (0, 6)",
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
                tx.forget_seen(&entry)?;
            }
            Ok(())
        })
    }

    /// The next edit of the slot was made while this one was shown, but its value never became
    /// true. Undoing the next one must therefore not return to it.
    fn forget_seen(&mut self, dropped: &Entry) -> Result<()> {
        self.rebase(dropped, true)?;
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
    fn return_to_server(&mut self, edit: EditId, like: &Entry) -> Result<()> {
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

    /// Carries out the user's decision about an edit that waits for them.
    pub fn resolve(&mut self, edit: EditId, how: Resolution) -> Result<()> {
        self.step(|tx| {
            let waiting = [IntentState::Parked, IntentState::Failed];
            let entry = tx.expect(edit, &waiting, IntentState::Queued)?;
            match how {
                Resolution::Discard => {
                    if entry.creates() {
                        for other in tx.dependents(entry.entity)? {
                            tx.discard(&other)?;
                        }
                        Ok(())
                    } else {
                        tx.discard(&entry)
                    }
                }
                Resolution::UseMine => {
                    if entry.problem == Some(StoredProblem::TaskGone) {
                        tx.restore_for(&entry)?;
                    }
                    let server = tx.server_value(entry.entity, entry.slot)?;
                    run(
                        tx.conn,
                        "UPDATE outbox SET expected = ?2, attempts = 0, next_at = NULL
                         WHERE seq = ?1",
                        params![edit.0, serde_json::to_string(&server)?],
                    )?;
                    if !entry.creates()
                        && !matches!(server, Value::Link(None) | Value::Comment(None))
                    {
                        // The user has now seen it, and it is what the edit replaces.
                        tx.return_to_server(edit, &entry)?;
                    }
                    tx.requeue_entry(&entry)
                }
            }
        })
    }

    fn discard(&mut self, entry: &Entry) -> Result<()> {
        self.move_to(entry, IntentState::Discarded)?;
        self.forget_seen(entry)
    }

    /// The user wants an edit on a task that is in the recycle bin: bring the task back first.
    fn restore_for(&mut self, entry: &Entry) -> Result<()> {
        for task in column::<i64>(
            self.conn,
            "SELECT lid FROM outbox_target WHERE seq = ?1 AND kind = 0",
            [entry.id.0],
        )? {
            let state = value(self.conn, "SELECT state FROM task_base WHERE lid = ?1", [task])?;
            match state {
                Some(PRESENT) => {}
                Some(IN_BIN) => {
                    let batch =
                        value(self.conn, "SELECT batch FROM outbox WHERE seq = ?1", [entry.id.0])?;
                    let batch = batch.ok_or(StoreError::NotFound)?;
                    self.push(&Edit::RestoreTask(TaskId(task)), batch, entry.created, None, None)?;
                }
                _ => return invalid("The task was erased in Wrike and cannot be brought back."),
            }
        }
        Ok(())
    }

    fn expect(&self, id: EditId, from: &[IntentState], to: IntentState) -> Result<Entry> {
        let entry = entry(self.conn, id)?;
        if from.contains(&entry.state) {
            Ok(entry)
        } else {
            Err(StoreError::WrongState { edit: id, from: entry.state.name(), to: to.name() })
        }
    }

    /// Forgets settled edits of batches made before `before`. They can then no longer be undone.
    pub fn prune_history(&mut self, before: Timestamp) -> Result<()> {
        self.step(|tx| {
            // A batch goes as a whole, and not while anything unsettled still builds on it.
            let old = "SELECT b.id FROM batch b WHERE b.created < ?1
               AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.batch = b.id AND o.state <= 4)
               AND NOT EXISTS (
                 SELECT 1 FROM outbox o JOIN outbox c ON c.seq = o.replaced_by
                 WHERE o.batch = b.id AND o.state = 6 AND (c.state <= 4 OR c.batch != b.id))
               AND NOT EXISTS (
                 SELECT 1 FROM outbox o JOIN outbox r ON r.replaced_by = o.seq
                 WHERE o.batch = b.id AND r.batch != b.id)";
            for batch in column::<i64>(tx.conn, old, [before.as_second()])? {
                run(
                    tx.conn,
                    "DELETE FROM outbox_target WHERE seq IN
                       (SELECT seq FROM outbox WHERE batch = ?1)",
                    [batch],
                )?;
                run(tx.conn, "DELETE FROM outbox WHERE batch = ?1", [batch])?;
                run(tx.conn, "DELETE FROM batch WHERE id = ?1", [batch])?;
            }
            Ok(())
        })
    }
}

/// Empty field values and "not set" are the same thing.
fn tidy(edit: &Edit) -> Edit {
    let blank = |value: &FieldValue| match value {
        FieldValue::Text(t) | FieldValue::Number(t) | FieldValue::Choice(t) => t.is_empty(),
        FieldValue::Choices(list) => list.is_empty(),
        FieldValue::Contacts(list) => list.is_empty(),
        _ => false,
    };
    match edit {
        Edit::SetField(task, field, Some(value)) if blank(value) => {
            Edit::SetField(*task, *field, None)
        }
        other => other.clone(),
    }
}

/// The neighbor of a place is only a way to describe it.
fn same_value(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Place { rank: a, .. }, Value::Place { rank: b, .. }) => a == b,
        _ => a == b,
    }
}

/// Reads a slot. A task that is not there has empty values.
pub(crate) fn task_value(slot: Slot, record: Option<&Record>) -> Value {
    let task = record.map(|r| &r.task);
    match slot {
        Slot::Exists | Slot::Whole => Value::Exists(record.is_some()),
        Slot::Title => Value::Text(task.map(|t| t.title.clone()).unwrap_or_default()),
        Slot::Status => Value::Status(task.map_or(model::StatusId(0), |t| t.status)),
        Slot::Importance => Value::Importance(task.map(|t| t.importance).unwrap_or_default()),
        Slot::Schedule => {
            Value::Schedule(task.map_or(model::Schedule::UNSCHEDULED, |t| t.schedule))
        }
        Slot::Description => Value::Text(record.map(|r| r.description.clone()).unwrap_or_default()),
        Slot::Field(id) => Value::Field(task.and_then(|t| t.fields.get(&id).cloned())),
        Slot::Assignee(id) => Value::Member(task.is_some_and(|t| t.assignees.contains(&id))),
        Slot::Folder(id) => Value::Member(task.is_some_and(|t| t.folders.contains(&id))),
        Slot::Parent(id) => Value::Member(task.is_some_and(|t| t.parents.contains(&id))),
        Slot::Place => {
            Value::Place { rank: task.map(|t| t.rank.clone()).unwrap_or_default(), next: None }
        }
    }
}
