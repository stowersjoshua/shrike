//! Reading. The same functions serve the interface, through a [`crate::Reader`], and the sync
//! engine, inside a write.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use api::{Id, wire};
use jiff::Timestamp;
use model::{
    Approval, ApprovalId, AttentionItem, Catalog, ContactId, Edit, EditId, FolderId, Link, Scope,
    StatusGroup, Task, TaskDetail, TaskId, TaskPatch, TaskSet,
};
use rusqlite::types::FromSql;
use rusqlite::{Connection, ToSql};

use crate::error::{Result, StoreError};
use crate::intent::{Entity, Entry, Intent, IntentState, Value, entries, entry, folded, target};
use crate::outbox::place::drop_unknown_place;
use crate::record::{
    self, LINK_COLUMNS, Record, TASK_COLUMNS, collect, column, exists, group_code, read_link,
    read_task, run, value,
};
use crate::tx::{Cache, Counts, Tx};
use crate::wire as convert;

/// The reference data, kept until it changes.
#[derive(Debug, Default)]
pub(crate) struct CatalogCache(RefCell<Option<(i64, Arc<Catalog>)>>);

impl CatalogCache {
    pub fn get(&self, conn: &Connection) -> Result<Arc<Catalog>> {
        let current = meta(conn, "catalog_generation")?.unwrap_or(0);
        if let Some((generation, catalog)) = &*self.0.borrow()
            && *generation == current
        {
            return Ok(catalog.clone());
        }
        let catalog = Arc::new(crate::catalog::load(conn)?);
        *self.0.borrow_mut() = Some((current, catalog.clone()));
        Ok(catalog)
    }

    fn copy(&self) -> Self {
        Self(RefCell::new(self.0.borrow().clone()))
    }
}

pub(crate) fn meta<T: FromSql>(conn: &Connection, key: &str) -> Result<Option<T>> {
    value(conn, "SELECT value FROM meta WHERE key = ?1", [key])
}

pub(crate) fn set_meta(conn: &Connection, key: &str, value: impl ToSql) -> Result<()> {
    run(
        conn,
        "INSERT INTO meta VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

pub(crate) fn bump(conn: &Connection, key: &str) -> Result<()> {
    run(
        conn,
        "INSERT INTO meta VALUES (?1, 1) ON CONFLICT(key) DO UPDATE SET value = value + 1",
        [key],
    )?;
    Ok(())
}

pub(crate) fn generation(conn: &Connection) -> Result<u64> {
    let stored: i64 = meta(conn, "generation")?.unwrap_or(0);
    Ok(u64::try_from(stored).unwrap_or(0))
}

pub(crate) fn root_folder(conn: &Connection) -> Result<Option<String>> {
    meta(conn, "root_folder")
}

/// The text that a created task carries. The time is part of it, because after a backup was
/// restored, numbers are given out again that already have a task in Wrike.
fn mark(device: &str, seq: i64, created: Timestamp) -> String {
    format!("{device}-{seq}-{}", created.as_second())
}

/// The edit whose mark this is, if this database made it.
pub(crate) fn seq_of_mark(conn: &Connection, text: &str) -> Result<Option<i64>> {
    let device: String = meta(conn, "device")?.unwrap_or_default();
    let numbers = text.strip_prefix(&device).and_then(|rest| rest.strip_prefix('-'));
    let seq = numbers.and_then(|rest| rest.split_once('-')).and_then(|(seq, _)| seq.parse().ok());
    let Some(seq) = seq else { return Ok(None) };
    let created = value(conn, "SELECT created FROM outbox WHERE seq = ?1", [seq])?;
    let Some(created) = created.map(record::time).transpose()? else { return Ok(None) };
    Ok((mark(&device, seq, created) == text).then_some(seq))
}

/// Whether comments, files and approvals were all loaded once. There is nothing to load for a
/// task that Wrike does not have yet.
pub(crate) fn is_complete(conn: &Connection, task: TaskId) -> Result<bool> {
    let sql = "SELECT 1 FROM task_base WHERE lid = ?1 AND (loaded = 7 OR state = 0)";
    exists(conn, sql, [task.0])
}

/// A consistent state of the data to read from.
#[derive(Clone, Copy, Debug)]
pub struct View<'a> {
    pub(crate) conn: &'a Connection,
    pub(crate) catalog: &'a CatalogCache,
}

/// For the interface.
impl View<'_> {
    /// Increases with every change.
    pub fn generation(&self) -> Result<u64> {
        generation(self.conn)
    }

    pub fn catalog(&self) -> Result<Arc<Catalog>> {
        self.catalog.get(self.conn)
    }

    /// The tasks of a scope with the links between them. Links are only shown while both of
    /// their tasks are here.
    pub fn tasks(&self, scope: Scope) -> Result<TaskSet> {
        let tasks = match scope {
            Scope::Folder(folder) => {
                let sql = format!(
                    "SELECT {TASK_COLUMNS} FROM task t WHERE t.lid IN
                       (SELECT h.task FROM folder_closure c JOIN task_home h
                          ON h.folder = c.descendant WHERE c.ancestor = ?1)"
                );
                collect(self.conn, &sql, [folder.0], read_task)?
            }
            Scope::MyWork => {
                let sql = format!(
                    "SELECT {TASK_COLUMNS} FROM task_assignee a JOIN task t ON t.lid = a.task
                     JOIN status s ON s.lid = t.status
                     WHERE a.contact = (SELECT value FROM meta WHERE key = 'me') AND s.grp = ?1"
                );
                collect(self.conn, &sql, [group_code(StatusGroup::Active)], read_task)?
            }
        };
        let ids: HashSet<TaskId> = tasks.iter().map(|t| t.id).collect();
        // For small scopes look links up, for large ones reading all of them is faster.
        let links = if ids.len() < 200 {
            self.links_touching(ids.iter().copied())?
        } else {
            let sql = format!("SELECT {LINK_COLUMNS} FROM link l ORDER BY l.lid");
            let mut links = collect(self.conn, &sql, [], read_link)?;
            links.retain(|l| ids.contains(&l.predecessor) || ids.contains(&l.successor));
            links
        };
        Ok(TaskSet { generation: self.generation()?, tasks, links })
    }

    fn links_touching(&self, tasks: impl Iterator<Item = TaskId>) -> Result<Vec<Link>> {
        let mut links = Vec::new();
        for task in tasks {
            links.extend(record::links_of(self.conn, task.0)?);
        }
        links.sort_by_key(|l| l.id);
        links.dedup_by_key(|l| l.id);
        Ok(links)
    }

    /// The current state of some tasks of a scope.
    pub fn patch(&self, scope: Scope, ids: &[TaskId]) -> Result<TaskPatch> {
        let mut patch = TaskPatch { generation: self.generation()?, ..TaskPatch::default() };
        let mut seen = HashSet::new();
        for id in ids.iter().filter(|id| seen.insert(**id)) {
            match self.task(*id)? {
                Some(task) if self.is_in(scope, *id)? => patch.present.push(task),
                _ => patch.absent.push(*id),
            }
        }
        // A link belongs to the scope while one of its ends does.
        let present: HashSet<TaskId> = patch.present.iter().map(|t| t.id).collect();
        for link in self.links_touching(seen.into_iter())? {
            let ends = [link.predecessor, link.successor];
            if ends.iter().any(|end| present.contains(end))
                || self.is_in(scope, ends[0])?
                || self.is_in(scope, ends[1])?
            {
                patch.links.push(link);
            }
        }
        Ok(patch)
    }

    fn is_in(&self, scope: Scope, task: TaskId) -> Result<bool> {
        match scope {
            Scope::Folder(folder) => exists(
                self.conn,
                "SELECT 1 FROM task_home h JOIN folder_closure c
                   ON c.descendant = h.folder AND c.ancestor = ?1 WHERE h.task = ?2",
                [folder.0, task.0],
            ),
            Scope::MyWork => exists(
                self.conn,
                "SELECT 1 FROM task_assignee a JOIN task t ON t.lid = a.task
                 JOIN status s ON s.lid = t.status
                 WHERE a.contact = (SELECT value FROM meta WHERE key = 'me') AND a.task = ?1
                   AND s.grp = ?2",
                [task.0, group_code(StatusGroup::Active)],
            ),
        }
    }

    /// One task as views show it.
    pub fn task(&self, id: TaskId) -> Result<Option<Task>> {
        record::task(self.conn, id.0)
    }

    /// Everything the detail pane shows. `None` if the task is not there.
    pub fn detail(&self, id: TaskId) -> Result<Option<TaskDetail>> {
        let Some(found) = record::record(self.conn, id.0)? else { return Ok(None) };
        let children = format!(
            "SELECT {TASK_COLUMNS} FROM task_parent p JOIN task t ON t.lid = p.child
             WHERE p.parent = ?1 ORDER BY t.rank DESC, t.lid"
        );
        let mut parents = Vec::new();
        for parent in &found.task.parents {
            parents.extend(self.task(*parent)?);
        }
        let mut links = Vec::new();
        for link in record::links_of(self.conn, id.0)? {
            let other = if link.predecessor == id { link.successor } else { link.predecessor };
            links.extend(self.task(other)?.map(|task| (link, task)));
        }
        let comments = format!(
            "SELECT {} FROM comment c WHERE c.task = ?1 ORDER BY c.created, c.lid",
            record::COMMENT_COLUMNS
        );
        let attachments = format!(
            "SELECT {} FROM attachment a WHERE a.task = ?1 ORDER BY a.created, a.lid",
            record::ATTACHMENT_COLUMNS
        );
        Ok(Some(TaskDetail {
            task: found.task,
            description: found.description,
            subtasks: collect(self.conn, &children, [id.0], read_task)?,
            parents,
            links,
            followers: found.followers,
            comments: collect(self.conn, &comments, [id.0], record::read_comment)?,
            attachments: collect(self.conn, &attachments, [id.0], record::read_attachment)?,
            approvals: self.approvals(id)?,
            complete: is_complete(self.conn, id)?,
        }))
    }

    fn approvals(&self, task: TaskId) -> Result<Vec<Approval>> {
        let rows = collect(
            self.conn,
            "SELECT lid, json FROM approval WHERE task = ?1 AND json IS NOT NULL ORDER BY lid",
            [task.0],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )?;
        let mut approvals = Vec::new();
        for (lid, json) in rows {
            let told: wire::Approval = serde_json::from_str(&json)?;
            let mut decisions = Vec::new();
            for decision in told.decisions.iter().flatten() {
                let Some(who) = convert::given(&decision.approver_id) else { continue };
                let who: Option<i64> = value(
                    self.conn,
                    "SELECT lid FROM contact WHERE remote_id = ?1",
                    [who.as_str()],
                )?;
                let status = convert::approval_status(decision.status.as_ref());
                if let (Some(who), Some(status)) = (who, status) {
                    decisions.push((ContactId(who), status));
                }
            }
            approvals.push(Approval {
                id: ApprovalId(lid),
                title: told.title.unwrap_or_default(),
                status: convert::approval_status(told.status.as_ref())
                    .unwrap_or(model::ApprovalStatus::Canceled),
                due: told.due_date,
                decisions,
            });
        }
        Ok(approvals)
    }

    /// Edits that wait for the user, oldest first.
    pub fn attention(&self) -> Result<Vec<AttentionItem>> {
        let catalog = self.catalog()?;
        let mut items = Vec::new();
        for waiting in entries(self.conn, "WHERE o.state IN (3, 4) AND o.state <= 4", [])? {
            let task = self.task_of(&waiting)?;
            let title = match task {
                Some(task) => self.title(task)?,
                None => None,
            };
            let show = |value: &Value| {
                crate::display::value(waiting.slot, value, &catalog, |id| {
                    self.title(id).ok().flatten()
                })
            };
            let edit = folded(self.conn, &waiting)?;
            let mine = show(&target(&edit, waiting.rank.as_deref()).1);
            let theirs = show(&self.server_value(waiting.entity, &waiting)?);
            let problem = waiting.problem.clone().ok_or_else(|| {
                StoreError::Damaged(format!("edit {} has no problem", waiting.id.0))
            })?;
            items.push(AttentionItem {
                id: waiting.id,
                task,
                task_title: title.unwrap_or_default(),
                edit,
                problem: problem.show(mine, theirs),
            });
        }
        Ok(items)
    }

    fn task_of(&self, entry: &Entry) -> Result<Option<TaskId>> {
        if let Entity::Task(id) = entry.entity {
            return Ok(Some(id));
        }
        let sql = "SELECT lid FROM outbox_target WHERE seq = ?1 AND kind = 0 AND own = 1";
        Ok(value(self.conn, sql, [entry.id.0])?.map(TaskId))
    }

    /// The title of a task, also of one that is no longer shown.
    fn title(&self, id: TaskId) -> Result<Option<String>> {
        if let Some(title) = value(self.conn, "SELECT title FROM task WHERE lid = ?1", [id.0])? {
            return Ok(Some(title));
        }
        let sql = "SELECT json ->> 'title' FROM task_base WHERE lid = ?1";
        Ok(value(self.conn, sql, [id.0])?.flatten())
    }

    pub fn attention_count(&self) -> Result<usize> {
        Ok(Counts::read(self.conn)?.attention)
    }

    /// Edits that Wrike has not confirmed yet.
    pub fn pending_count(&self) -> Result<usize> {
        Ok(Counts::read(self.conn)?.pending)
    }

    pub fn load_local(&self, key: &str) -> Result<Option<String>> {
        value(self.conn, "SELECT value FROM local_value WHERE key = ?1", [key])
    }
}

/// For the sync engine.
impl View<'_> {
    /// Wrike's id for something, once it has one.
    pub fn remote_id(&self, entity: Entity) -> Result<Option<Id>> {
        let sql = format!("SELECT remote_id FROM {} WHERE lid = ?1", entity.table());
        self.remote(&sql, entity.code().1)
    }

    pub fn remote_folder(&self, id: FolderId) -> Result<Option<Id>> {
        self.remote("SELECT remote_id FROM folder WHERE lid = ?1", id.0)
    }

    pub fn remote_contact(&self, id: ContactId) -> Result<Option<Id>> {
        self.remote("SELECT remote_id FROM contact WHERE lid = ?1", id.0)
    }

    pub fn remote_field(&self, id: model::FieldId) -> Result<Option<Id>> {
        self.remote("SELECT remote_id FROM field WHERE lid = ?1", id.0)
    }

    /// `None` also for the stand-ins of statuses that Wrike never named.
    pub fn remote_status(&self, id: model::StatusId) -> Result<Option<Id>> {
        self.remote(
            "SELECT remote_id FROM status WHERE lid = ?1 AND remote_id NOT LIKE 'group:%'",
            id.0,
        )
    }

    fn remote(&self, sql: &str, lid: i64) -> Result<Option<Id>> {
        Ok(value::<Option<String>>(self.conn, sql, [lid])?.flatten().map(Id::from))
    }

    /// The account's virtual top folder. Tasks that are only subtasks are created in it.
    pub fn root_folder(&self) -> Result<Option<Id>> {
        Ok(root_folder(self.conn)?.map(Id::from))
    }

    pub fn folder_by_remote(&self, id: &Id) -> Result<Option<FolderId>> {
        let sql = "SELECT lid FROM folder WHERE remote_id = ?1";
        Ok(value(self.conn, sql, [id.as_str()])?.map(FolderId))
    }

    pub fn task_by_remote(&self, id: &Id) -> Result<Option<TaskId>> {
        let sql = "SELECT lid FROM task_base WHERE remote_id = ?1";
        Ok(value(self.conn, sql, [id.as_str()])?.map(TaskId))
    }

    /// Edits that are not settled: live, or waiting for the user. Oldest first.
    pub fn unsettled(&self) -> Result<Vec<Intent>> {
        self.intents(entries(self.conn, "WHERE o.state <= 4", [])?)
    }

    /// Those of [`Self::unsettled`] that bring a file to Wrike. Cheap, however many others wait.
    pub fn uploads(&self) -> Result<Vec<Intent>> {
        // With the plus sign, SQLite looks for attachments and not for everything that waits.
        let mut found = entries(self.conn, "WHERE o.entity_kind = 3 AND +o.state <= 4", [])?;
        found.retain(|entry| matches!(entry.edit, Edit::AddAttachment { .. }));
        self.intents(found)
    }

    /// One edit in whatever state it is.
    pub fn intent(&self, id: EditId) -> Result<Intent> {
        self.show_intent(entry(self.conn, id)?)
    }

    /// Edits that can be sent now, oldest first. Several edits of one task can share a request.
    ///
    /// An edit is held back while something it names has no id in Wrike yet or is still to be
    /// restored, while another edit of the same thing is on its way, while an earlier one waits,
    /// or while its time has not come. Deleting a task comes after everything that was done to it.
    /// A new task also waits for an earlier one that it was put next to, but only while that one
    /// is on its way: a place is not worth holding back what was typed.
    pub fn sendable(&self, now: Timestamp) -> Result<Vec<Intent>> {
        let mut waiting = Vec::new();
        for entry in entries(self.conn, "WHERE o.state <= 4", [])? {
            let mut named = collect(
                self.conn,
                "SELECT kind, lid FROM outbox_target WHERE seq = ?1",
                [entry.id.0],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )?;
            named.push(entry.entity.code());
            waiting.push((entry, named));
        }
        // An older edit can wait behind a newer one that is on its way, if the user decided to
        // send it after all.
        let mut busy: HashSet<(i64, i64)> = HashSet::new();
        let mut restored: HashSet<(i64, i64)> = HashSet::new();
        for (entry, named) in &waiting {
            if entry.state.is_live() && entry.state != IntentState::Queued {
                busy.extend(named);
            } else if entry.state.is_live() && matches!(entry.edit, Edit::RestoreTask(_)) {
                restored.insert(entry.entity.code());
            }
        }
        // Creates that only go on after a decision of the user.
        let mut stuck: HashSet<(i64, i64)> = HashSet::new();
        // New tasks that will soon have an id.
        let mut coming: HashSet<TaskId> = HashSet::new();
        let mut ready = Vec::new();
        let mut used: HashSet<(i64, i64)> = HashSet::new();
        for (entry, named) in waiting {
            let own = entry.entity.code();
            let mut unplaced = false;
            if let Edit::CreateTask(new) = &entry.edit {
                unplaced = new.place.is_some_and(|(anchor, _)| coming.contains(&anchor));
                if let (Entity::Task(task), true) = (entry.entity, entry.state.is_live()) {
                    coming.insert(task);
                }
            }
            if entry.state != IntentState::Queued {
                if entry.state.needs_attention() && entry.creates() {
                    stuck.insert(own);
                }
                continue;
            }
            let restores = matches!(entry.edit, Edit::RestoreTask(_));
            if !restores && named.iter().any(|item| restored.contains(item)) {
                continue;
            }
            let not_yet = unplaced || entry.next_at.is_some_and(|at| at > now);
            let too_early = matches!(entry.edit, Edit::DeleteTask(_)) && used.contains(&own);
            if not_yet || too_early || named.iter().any(|item| busy.contains(item)) {
                busy.extend(named);
                continue;
            }
            let mut nameless = false;
            for item in named.iter().filter(|item| !(entry.creates() && **item == own)) {
                let entity = Entity::from_code(item.0, item.1)?;
                nameless |= self.remote_id(entity)?.is_none();
            }
            if nameless {
                // It waits for a create. Other edits of the tasks it names need not wait for it,
                // and if that create needs the user, neither do later ones of the same task.
                if !named.iter().any(|item| stuck.contains(item)) {
                    busy.insert(own);
                } else if entry.creates() {
                    stuck.insert(own);
                    coming.retain(|task| Entity::Task(*task) != entry.entity);
                }
                continue;
            }
            used.extend(named);
            ready.push(entry);
        }
        self.intents(ready)
    }

    fn intents(&self, entries: Vec<Entry>) -> Result<Vec<Intent>> {
        entries.into_iter().map(|entry| self.show_intent(entry)).collect()
    }

    fn show_intent(&self, entry: Entry) -> Result<Intent> {
        let mut edit = folded(self.conn, &entry)?;
        drop_unknown_place(self.conn, &mut edit)?;
        let device: String = meta(self.conn, "device")?.unwrap_or_default();
        Ok(Intent {
            wanted: target(&edit, entry.rank.as_deref()).1,
            mark: mark(&device, entry.id.0, entry.created),
            id: entry.id,
            entity: entry.entity,
            slot: entry.slot,
            edit,
            expected: entry.expected,
            rank: entry.rank,
            state: entry.state,
            attempts: entry.attempts,
            next_at: entry.next_at,
            created: entry.created,
        })
    }

    /// What Wrike has where an edit wants to write, as far as we know. Compare it with
    /// [`Intent::expected`] and [`Intent::wanted`] to find conflicts.
    pub fn current_value(&self, edit: EditId) -> Result<Value> {
        let entry = entry(self.conn, edit)?;
        self.server_value(entry.entity, &entry)
    }

    fn server_value(&self, entity: Entity, entry: &Entry) -> Result<Value> {
        let mut cache = self.lookups()?;
        Tx::new(self.conn, &mut cache, 0).server_value(entity, entry.slot)
    }

    /// What reading stored answers needs. Everything that they name got its local id when they
    /// were stored, so nothing is written, and this also works on a read-only connection.
    fn lookups(&self) -> Result<Cache> {
        self.catalog()?;
        Ok(Cache { catalog: self.catalog.copy(), ..Cache::default() })
    }

    /// A task as Wrike has it, without the user's edits. `None` if it is deleted or unknown.
    pub fn server_task(&self, id: TaskId) -> Result<Option<Task>> {
        let mut cache = self.lookups()?;
        let base = Tx::new(self.conn, &mut cache, 0).base_record(id.0)?;
        let Some((Record { mut task, .. }, true)) = base else { return Ok(None) };
        let sql = "SELECT count(*) FROM comment_base WHERE task = ?1 AND state = 1";
        task.comment_count = value(self.conn, sql, [id.0])?.unwrap_or(0);
        Ok(Some(task))
    }

    /// Tasks whose last answer could not be used.
    pub fn to_refetch(&self) -> Result<Vec<(TaskId, Id)>> {
        collect(
            self.conn,
            "SELECT lid, remote_id FROM task_base WHERE refetch = 1 AND remote_id IS NOT NULL",
            [],
            |row| Ok((TaskId(row.get(0)?), Id::from(row.get::<_, String>(1)?))),
        )
    }

    /// Links that some task names but whose ends we do not know.
    pub fn links_to_fetch(&self) -> Result<Vec<Id>> {
        let sql = "SELECT remote_id FROM link_base WHERE refetch = 1 AND remote_id IS NOT NULL";
        Ok(column::<String>(self.conn, sql, [])?.into_iter().map(Id::from).collect())
    }

    /// All links we have, for reading their type and lag again.
    pub fn known_links(&self, scope: Scope) -> Result<Vec<Id>> {
        let mut out = Vec::new();
        for link in self.tasks(scope)?.links {
            out.extend(self.remote_id(Entity::Link(link.id))?);
        }
        Ok(out)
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
