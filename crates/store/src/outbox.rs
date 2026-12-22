//! Accepting, combining and settling the user's edits.

mod order;
pub(crate) mod place;
pub(crate) mod retarget;
mod saw;
mod settle;
mod undo;

pub(crate) use undo::first_made;

use jiff::Timestamp;
use model::replay;
use model::{
    AttachmentId, CommentId, Edit, EditBatch, EditId, FieldValue, LinkId, Receipt, TaskId,
    UndoToken,
};
use rusqlite::params;

use crate::error::{Result, StoreError, invalid};
use crate::intent::{
    Entity, Entry, IntentState, Slot, StoredProblem, Value, creates, entries, entry, set_state,
    target, unsettled_of,
};
use crate::record::{self, Record, column, exists, run};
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
            for edit in &tx.in_link_order(&batch.edits)? {
                if let Some(task) = tx.push(edit, id, now, None, None)? {
                    created.push(task);
                }
            }
            Ok(Receipt { undo: UndoToken(id), created, folders: Vec::new() })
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
        let new = entry(self.conn, id)?;
        self.note_seen(&new)?;
        Ok(new)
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
            Edit::CreateFolder(_)
            | Edit::RenameFolder(..)
            | Edit::DeleteFolder(_)
            | Edit::RestoreFolder(_) => return invalid(model::NO_FOLDER_EDITS_YET),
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
            // A create that waits still puts the task where it says.
            let sets = create.and_then(|create| match (&create.edit, new.slot) {
                (Edit::CreateTask(it), Slot::Folder(id)) => Some(it.folder == Some(id)),
                (Edit::CreateTask(it), Slot::Parent(id)) => Some(it.parent == Some(id)),
                _ => None,
            });
            let found = match sets {
                Some(member) => Value::Member(member),
                None => self.server_value(new.entity, new.slot)?,
            };
            !creates(&new.edit) && found == self.wanted(new)
        };
        if unneeded {
            return self.move_to(new, IntentState::Void);
        }
        Ok(())
    }

    fn wanted(&self, entry: &Entry) -> Value {
        target(&entry.edit, entry.rank.as_deref()).1
    }

    /// Unsent edits that make no sense without `entity`, which was never sent either. With `by`
    /// also those that this edit took over.
    fn dependents(&self, entity: Entity, by: Option<EditId>) -> Result<Vec<Entry>> {
        let mut open = vec![entity];
        let mut found: Vec<Entry> = Vec::new();
        while let Some(entity) = open.pop() {
            let (kind, lid) = entity.code();
            let named = entries(
                self.conn,
                "WHERE (o.state <= 4 OR o.replaced_by = ?3)
                   AND ((o.entity_kind = ?1 AND o.entity = ?2) OR o.seq IN
                     (SELECT seq FROM outbox_target WHERE kind = ?1 AND lid = ?2))",
                (kind, lid, by.map(|by| by.0)),
            )?;
            for entry in named {
                let taken = by.is_some() && entry.replaced_by == by;
                if (taken || entry.state.is_unsent()) && !found.iter().any(|e| e.id == entry.id) {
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
        for entry in self.dependents(entity, None)? {
            if entry.id != into {
                self.replace(&entry, into)?;
            }
        }
        Ok(())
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
        // Two waiting edits of one slot could be sent in any order.
        self.combine(&entry)?;
        // Later edits first looked at a world without this one, so they look again.
        for later in unsettled_of(self.conn, entry.entity)? {
            if later.id > entry.id && later.state == IntentState::Queued {
                self.combine(&later)?;
            }
        }
        Ok(())
    }

    /// Forgets settled edits of batches made before `before`. They can then no longer be undone.
    pub fn prune_history(&mut self, before: Timestamp) -> Result<()> {
        self.step(|tx| {
            // A batch goes as a whole, and not while anything unsettled still builds on it.
            // An undo is only known as one by the batch that it undid, so that one stays as long.
            let old = "SELECT b.id FROM batch b WHERE b.created < ?1
               AND NOT EXISTS (SELECT 1 FROM batch u WHERE u.id = b.undone_by)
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
