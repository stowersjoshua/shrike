//! Taking in what Wrike answered.

use std::collections::{HashMap, HashSet};

use api::{Id, wire};
use jiff::{SignedDuration, Timestamp};
use model::{CommentId, Edit, FolderId, LinkId, TaskId};
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Result, StoreError};
use crate::intent::{Entity, Entry, entries};
use crate::project::{GONE, IN_BIN, PRESENT, UNKNOWN};
use crate::record::{collect, column, exists, link_kind_code, run, value};
use crate::tx::{Known, Tx};
use crate::view;
use crate::wire as convert;

/// Counts requests. Take a number with [`crate::Store::next_request`] when a request leaves, and
/// pass it along with the answer, so that late answers cannot bring back an old state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestNo(pub u64);

/// What became of a task in an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Stored,
    /// We already know something newer.
    Older,
    /// It cannot be used, because the request left before our latest write to the task or because
    /// it tells too little about a new task. The task is noted in [`crate::View::to_refetch`].
    Refetch,
}

/// What Wrike says after a write. Edits of one request are confirmed together.
#[derive(Clone, Copy, Debug)]
pub enum Confirmed<'a> {
    /// The answer to creating, changing, deleting or restoring a task.
    Task(&'a wire::Task),
    Link(&'a wire::Dependency),
    Comment(&'a wire::Comment),
    Attachment(&'a wire::Attachment),
    /// A link or a comment was deleted, or was already gone.
    Removed,
    /// A later answer that was already applied shows the effect.
    Seen,
}

/// The result of comparing a full list of ids with what we have.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanDiff {
    /// Tasks we do not know, or know only in an older state.
    pub fetch: Vec<Id>,
    /// Tasks we have in this folder that the list does not name. Only suspects: read them by id
    /// before removing anything.
    pub missing: Vec<(TaskId, Id)>,
}

/// How long a task must stay unreadable before it is removed.
const SECOND_LOOK: SignedDuration = SignedDuration::from_mins(10);

struct BaseRow {
    state: i64,
    updated: Option<i64>,
    fetched_no: i64,
    acked_no: i64,
    json: Option<String>,
}

impl RequestNo {
    fn number(self) -> i64 {
        i64::try_from(self.0).unwrap_or(i64::MAX)
    }
}

impl Tx<'_> {
    /// Takes in one task from any answer. `asked` is the number of the request.
    pub fn apply_task(&mut self, task: &wire::Task, asked: RequestNo) -> Result<Applied> {
        self.step(|tx| {
            let (lid, created) = tx.find_task(task)?;
            let applied = tx.store_task(lid, task, asked, false)?;
            if let Some(entry) = created {
                tx.settle_acknowledged(&entry)?;
            }
            if task.dependency_ids.is_some() {
                tx.match_links(std::slice::from_ref(task), asked)?;
            }
            Ok(applied)
        })
    }

    /// The local id of a task from an answer. Recognizes a task that we created ourselves but
    /// whose answer was lost, by the mark it carries, and returns the edit that created it.
    fn find_task(&mut self, task: &wire::Task) -> Result<(i64, Option<Entry>)> {
        let mark = task
            .metadata
            .iter()
            .flatten()
            .find(|m| m.key == convert::MARK_KEY)
            .and_then(|m| m.value.as_deref());
        if let Some(seq) = mark.and_then(|m| view::seq_of_mark(self.conn, m).transpose()) {
            let created = entries(
                self.conn,
                "WHERE o.seq = ?1 AND o.entity_kind = 0 AND o.state <= 4",
                [seq?],
            )?;
            if let Some(entry) = created.into_iter().find(Entry::creates) {
                self.bind(entry.entity, &task.id)?;
                self.created_by_us(entry.entity)?;
                return Ok((entry.entity.code().1, Some(entry)));
            }
        }
        Ok((self.lid(Known::Task, &task.id)?, None))
    }

    /// Nothing can hang off a task that was just created, so its details count as loaded.
    fn created_by_us(&mut self, entity: Entity) -> Result<()> {
        if let Entity::Task(task) = entity {
            run(self.conn, "UPDATE task_base SET loaded = 7 WHERE lid = ?1", [task.0])?;
        }
        Ok(())
    }

    fn base_row(&self, lid: i64) -> Result<BaseRow> {
        self.conn
            .prepare_cached(
                "SELECT state, updated, fetched_no, acked_no, json FROM task_base WHERE lid = ?1",
            )?
            .query_row([lid], |row| {
                Ok(BaseRow {
                    state: row.get(0)?,
                    updated: row.get(1)?,
                    fetched_no: row.get(2)?,
                    acked_no: row.get(3)?,
                    json: row.get(4)?,
                })
            })
            .optional()?
            .ok_or(StoreError::NotFound)
    }

    /// With `confirms`, the answer belongs to our own write, and only the time that Wrike gave it
    /// can make it old.
    fn store_task(
        &mut self,
        lid: i64,
        task: &wire::Task,
        asked: RequestNo,
        confirms: bool,
    ) -> Result<Applied> {
        let old = self.base_row(lid)?;
        let updated = task.updated_date.map(|t| t.as_second());
        let asked = asked.number();
        if !confirms {
            if asked <= old.acked_no {
                if updated < old.updated {
                    return Ok(Applied::Older);
                }
                run(self.conn, "UPDATE task_base SET refetch = 1 WHERE lid = ?1", [lid])?;
                return Ok(Applied::Refetch);
            }
            // An answer without a time is as new as its request.
            let known = old.state != UNKNOWN;
            let updated = updated.or(old.updated);
            if known && (updated, asked) <= (old.updated, old.fetched_no) {
                return Ok(Applied::Older);
            }
        } else if updated.is_some() && updated < old.updated {
            // A list that left after our write was faster and shows what happened since.
            run(
                self.conn,
                "UPDATE task_base SET acked_no = ?2, refetch = 1 WHERE lid = ?1",
                [lid, RequestNo(self.requests).number()],
            )?;
            return Ok(Applied::Older);
        }
        let json = convert::merge_task(old.json.as_deref(), task)?;
        let merged: wire::Task = serde_json::from_str(&json)?;
        if merged.title.is_none() {
            run(self.conn, "UPDATE task_base SET refetch = 1 WHERE lid = ?1", [lid])?;
            return Ok(Applied::Refetch);
        }
        let state = match merged.scope.as_ref().is_some_and(wire::ItemScope::is_deleted) {
            true => IN_BIN,
            false => PRESENT,
        };
        // While our own write is being confirmed, everything asked before now is out of date.
        let now = RequestNo(self.requests).number();
        let (fetched, acked) = if confirms { (now, now) } else { (asked, old.acked_no) };
        run(
            self.conn,
            "UPDATE task_base SET state = ?2, updated = ?3, fetched_no = ?4, acked_no = ?5,
               refetch = 0, missing_since = NULL, json = ?6 WHERE lid = ?1",
            params![lid, state, merged.updated_date.map(|t| t.as_second()), fetched, acked, json],
        )?;
        if old.state != state || old.json.as_deref() != Some(json.as_str()) {
            self.work.tasks.insert(lid);
        }
        Ok(Applied::Stored)
    }

    /// Takes in Wrike's answer to a write of ours.
    pub(crate) fn confirm(&mut self, entry: &Entry, confirmed: &Confirmed) -> Result<Applied> {
        let entity = entry.entity;
        let now = RequestNo(self.requests);
        match *confirmed {
            Confirmed::Task(task) => {
                let Entity::Task(lid) = entity else { return Err(mismatch(entry)) };
                let bound = "SELECT 1 FROM task_base WHERE lid = ?1 AND remote_id != ?2";
                if exists(self.conn, bound, params![lid.0, task.id.as_str()])? {
                    if !entry.creates() {
                        return Err(mismatch(entry));
                    }
                    // Two requests for one create arrived. We already work with the other task,
                    // and this one must not take its place.
                    let twin = self.lid(Known::Task, &task.id)?;
                    return self.store_task(twin, task, now, false);
                }
                self.bind(entity, &task.id)?;
                if matches!(entry.edit, Edit::CreateTask(_)) {
                    self.created_by_us(entity)?;
                }
                let applied = self.store_task(lid.0, task, now, true)?;
                if task.dependency_ids.is_some() {
                    self.match_links(std::slice::from_ref(task), now)?;
                }
                return Ok(applied);
            }
            Confirmed::Link(link) => {
                self.bind(entity, &link.id)?;
                let Entity::Link(lid) = entity else { return Err(mismatch(entry)) };
                self.store_link(lid.0, link, now, true)?;
            }
            Confirmed::Comment(comment) => {
                self.bind(entity, &comment.id)?;
                let (Entity::Comment(lid), Some(task)) = (entity, self.own_task(entry)?) else {
                    return Err(mismatch(entry));
                };
                self.store_comment(lid.0, task, comment, now, true)?;
            }
            Confirmed::Attachment(file) => {
                self.bind(entity, &file.id)?;
                let (Entity::Attachment(lid), Some(task)) = (entity, self.own_task(entry)?) else {
                    return Err(mismatch(entry));
                };
                self.store_attachment(lid.0, task, file, now, true)?;
                self.count_attachment(task)?;
            }
            Confirmed::Removed => {
                if matches!(entity, Entity::Task(_)) {
                    return Err(mismatch(entry));
                }
                self.forget_entity(entity, now)?;
            }
            Confirmed::Seen => {
                let (table, lid) = (entity.table(), entity.code().1);
                let sql = format!("UPDATE {table} SET acked_no = fetched_no WHERE lid = ?1");
                run(self.conn, &sql, [lid])?;
            }
        }
        Ok(Applied::Stored)
    }

    fn own_task(&self, entry: &Entry) -> Result<Option<i64>> {
        value(
            self.conn,
            "SELECT lid FROM outbox_target WHERE seq = ?1 AND kind = 0 AND own = 1",
            [entry.id.0],
        )
    }

    /// The task's own number of files is only right again after the next read.
    fn count_attachment(&mut self, task: i64) -> Result<()> {
        if let Some(json) = self.base_row(task)?.json {
            let mut told: wire::Task = serde_json::from_str(&json)?;
            told.attachment_count = Some(told.attachment_count.unwrap_or(0) + 1);
            run(
                self.conn,
                "UPDATE task_base SET json = ?2, refetch = 1 WHERE lid = ?1",
                params![task, serde_json::to_string(&told)?],
            )?;
            self.work.tasks.insert(task);
        }
        Ok(())
    }

    /// Gives one of our own creations the id that Wrike chose.
    fn bind(&mut self, entity: Entity, remote: &Id) -> Result<()> {
        let (table, lid) = (entity.table(), entity.code().1);
        let find = format!("SELECT lid FROM {table} WHERE remote_id = ?1");
        let other: Option<i64> = value(self.conn, &find, [remote.as_str()])?;
        match other {
            Some(other) if other == lid => return Ok(()),
            // A list was faster than the answer and the item came in as a stranger.
            Some(other) => self.absorb(entity, Entity::from_code(entity.code().0, other)?)?,
            None => {}
        }
        let sql = format!("UPDATE {table} SET remote_id = ?2 WHERE lid = ?1");
        run(self.conn, &sql, params![lid, remote.as_str()])?;
        Ok(())
    }

    /// Makes `keep` the only local form of an item that got two.
    fn absorb(&mut self, keep: Entity, other: Entity) -> Result<()> {
        let (kind, from) = other.code();
        let to = keep.code().1;
        let conn = self.conn;
        self.cache.forget();
        run(conn, &format!("UPDATE {} SET remote_id = NULL WHERE lid = ?1", keep.table()), [from])?;
        match keep {
            Entity::Task(_) => {
                let columns = "state, updated, fetched_no, acked_no, refetch, missing_since, json";
                let sql = format!(
                    "UPDATE task_base SET ({columns}) =
                       (SELECT {columns} FROM task_base WHERE lid = ?1) WHERE lid = ?2"
                );
                run(conn, &sql, [from, to])?;
                run(conn, "UPDATE task_base SET state = 3, json = NULL WHERE lid = ?1", [from])?;
                for (table, column) in [
                    ("link_base", "predecessor"),
                    ("link_base", "successor"),
                    ("comment_base", "task"),
                    ("attachment_base", "task"),
                    ("approval", "task"),
                ] {
                    run(
                        conn,
                        &format!("UPDATE {table} SET {column} = ?2 WHERE {column} = ?1"),
                        [from, to],
                    )?;
                }
                self.work.tasks.extend([from, to]);
                self.work.tasks.extend(column::<i64>(
                    conn,
                    "SELECT child FROM task_parent WHERE parent = ?1",
                    [from],
                )?);
                self.work.links.extend(column::<i64>(
                    conn,
                    "SELECT lid FROM link_base WHERE predecessor = ?1 OR successor = ?1",
                    [to],
                )?);
                for (table, work) in [
                    ("comment_base", &mut self.work.comments),
                    ("attachment_base", &mut self.work.attachments),
                ] {
                    let sql = format!("SELECT lid FROM {table} WHERE task = ?1");
                    work.extend(column::<i64>(conn, &sql, [to])?);
                }
            }
            Entity::Link(_) => {
                run(conn, "UPDATE link_base SET state = 3 WHERE lid = ?1", [from])?;
                self.work.links.extend([from, to]);
            }
            Entity::Comment(_) => {
                run(conn, "UPDATE comment_base SET state = 3 WHERE lid = ?1", [from])?;
                self.work.comments.extend([from, to]);
                self.work.comments.extend(column::<i64>(
                    conn,
                    "SELECT lid FROM comment WHERE reply_to = ?1",
                    [from],
                )?);
            }
            Entity::Attachment(_) => {
                run(conn, "UPDATE attachment_base SET state = 3 WHERE lid = ?1", [from])?;
                self.work.attachments.extend([from, to]);
            }
        }
        // The user may already have edited the stranger.
        let named = entries(
            conn,
            "WHERE (o.entity_kind = ?1 AND o.entity = ?2) OR o.seq IN
               (SELECT seq FROM outbox_target WHERE kind = ?1 AND lid = ?2)",
            (kind, from),
        )?;
        for mut entry in named {
            retarget(&mut entry.edit, other, keep);
            run(
                conn,
                "UPDATE outbox SET edit = ?2 WHERE seq = ?1",
                params![entry.id.0, serde_json::to_string(&entry.edit)?],
            )?;
            self.touch(&entry)?;
        }
        run(
            conn,
            "UPDATE outbox SET entity = ?3 WHERE entity_kind = ?1 AND entity = ?2",
            [kind, from, to],
        )?;
        run(
            conn,
            "UPDATE OR REPLACE outbox_target SET lid = ?3 WHERE kind = ?1 AND lid = ?2",
            [kind, from, to],
        )?;
        Ok(())
    }

    /// Compares the link ids that tasks name with the links we have. Creating a link does not
    /// change the time of its tasks, so this is how links made elsewhere are noticed: read
    /// `dependencyIds` for a whole space from time to time and pass the pages here. The tasks
    /// themselves are not touched. Links to load are then listed in [`crate::View::links_to_fetch`].
    pub fn apply_link_scan(&mut self, tasks: &[wire::Task], asked: RequestNo) -> Result<()> {
        self.step(|tx| tx.match_links(tasks, asked))
    }

    fn match_links(&mut self, tasks: &[wire::Task], asked: RequestNo) -> Result<()> {
        struct Known {
            lid: i64,
            state: i64,
            /// Newer than the answer that is being applied.
            fresh: bool,
        }
        let asked = asked.number();
        let read = |row: &rusqlite::Row<'_>| {
            let newest: i64 = row.get(3)?;
            let known = Known { lid: row.get(1)?, state: row.get(2)?, fresh: newest >= asked };
            Ok((row.get::<_, String>(0)?, known))
        };
        let named: HashSet<&str> = tasks
            .iter()
            .flat_map(|task| task.dependency_ids.iter().flatten())
            .map(Id::as_str)
            .collect();
        let mut known: HashMap<String, Known> = HashMap::new();
        for task in tasks.iter().filter(|task| task.dependency_ids.is_some()) {
            let lid: Option<i64> = value(
                self.conn,
                "SELECT lid FROM task_base WHERE remote_id = ?1",
                [task.id.as_str()],
            )?;
            if let Some(lid) = lid {
                known.extend(collect(
                    self.conn,
                    "SELECT remote_id, lid, state, max(fetched_no, acked_no) FROM link_base
                     WHERE (predecessor = ?1 OR successor = ?1) AND remote_id IS NOT NULL",
                    [lid],
                    read,
                )?);
            }
        }
        for (remote, link) in &known {
            if link.state == PRESENT && !link.fresh && !named.contains(remote.as_str()) {
                run(self.conn, "UPDATE link_base SET state = 3 WHERE lid = ?1", [link.lid])?;
                self.work.links.insert(link.lid);
            }
        }
        for remote in named {
            match known.get(remote) {
                Some(link) if link.state == PRESENT || link.fresh => {}
                _ => {
                    run(
                        self.conn,
                        "INSERT INTO link_base(remote_id, refetch) VALUES (?1, 1)
                         ON CONFLICT(remote_id) DO UPDATE SET refetch = 1
                         WHERE state != 1 AND refetch = 0 AND max(fetched_no, acked_no) < ?2",
                        params![remote, asked],
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Takes in links with all their properties.
    pub fn apply_links(&mut self, links: &[wire::Dependency], asked: RequestNo) -> Result<()> {
        self.step(|tx| {
            for link in links {
                run(
                    tx.conn,
                    "INSERT OR IGNORE INTO link_base(remote_id) VALUES (?1)",
                    [link.id.as_str()],
                )?;
                if let Some(lid) = tx.by_remote("link_base", &link.id)? {
                    tx.store_link(lid, link, asked, false)?;
                }
            }
            Ok(())
        })
    }

    fn by_remote(&self, table: &str, remote: &Id) -> Result<Option<i64>> {
        let sql = format!("SELECT lid FROM {table} WHERE remote_id = ?1");
        value(self.conn, &sql, [remote.as_str()])
    }

    /// Whether an answer is newer than what a row without a time of its own holds.
    fn is_news(&self, table: &str, lid: i64, asked: RequestNo) -> Result<bool> {
        let sql =
            format!("SELECT 1 FROM {table} WHERE lid = ?1 AND fetched_no < ?2 AND acked_no < ?2");
        exists(self.conn, &sql, [lid, asked.number()])
    }

    fn store_link(
        &mut self,
        lid: i64,
        link: &wire::Dependency,
        asked: RequestNo,
        confirms: bool,
    ) -> Result<()> {
        if !confirms && !self.is_news("link_base", lid, asked)? {
            return Ok(());
        }
        // Links between projects are not shown, and an answer without both ends is no use.
        let (Some(from), Some(to)) =
            (convert::given(&link.predecessor_id), convert::given(&link.successor_id))
        else {
            return Ok(());
        };
        let (from, to) = (self.lid(Known::Task, from)?, self.lid(Known::Task, to)?);
        run(
            self.conn,
            "UPDATE link_base SET state = 1, refetch = 0, predecessor = ?2, successor = ?3,
               kind = ?4, lag = ?5, fetched_no = ?6, acked_no = iif(?7, ?6, acked_no)
             WHERE lid = ?1",
            params![
                lid,
                from,
                to,
                link_kind_code(convert::link_kind(link.relation_type.as_ref())),
                link.lag_time.unwrap_or(0),
                asked.number(),
                confirms
            ],
        )?;
        self.work.links.insert(lid);
        Ok(())
    }

    /// Links that were asked for by id but no longer exist.
    pub fn links_gone(&mut self, links: &[Id], asked: RequestNo) -> Result<()> {
        self.step(|tx| {
            for link in links {
                if let Some(lid) = tx.by_remote("link_base", link)?
                    && tx.is_news("link_base", lid, asked)?
                {
                    run(tx.conn, "UPDATE link_base SET refetch = 0 WHERE lid = ?1", [lid])?;
                    tx.forget_entity(Entity::Link(LinkId(lid)), asked)?;
                }
            }
            Ok(())
        })
    }

    /// Notes that a link, comment or file is gone.
    fn forget_entity(&mut self, entity: Entity, asked: RequestNo) -> Result<()> {
        let (table, lid) = (entity.table(), entity.code().1);
        let sql =
            format!("UPDATE {table} SET state = 3, fetched_no = ?2, acked_no = ?2 WHERE lid = ?1");
        run(self.conn, &sql, [lid, asked.number()])?;
        match entity {
            Entity::Task(id) => _ = self.work.tasks.insert(id.0),
            Entity::Link(id) => _ = self.work.links.insert(id.0),
            Entity::Attachment(id) => _ = self.work.attachments.insert(id.0),
            Entity::Comment(CommentId(id)) => {
                self.work.comments.insert(id);
                self.work.comments.extend(column::<i64>(
                    self.conn,
                    "SELECT lid FROM comment WHERE reply_to = ?1",
                    [id],
                )?);
            }
        }
        Ok(())
    }

    /// Takes in comments of any tasks, such as everything written lately. Comments on tasks that
    /// we do not have are skipped; they are loaded with the task.
    pub fn apply_comments(&mut self, comments: &[wire::Comment], asked: RequestNo) -> Result<()> {
        self.step(|tx| {
            for comment in comments {
                let Some(task) = convert::given(&comment.task_id) else { continue };
                if let Some(task) = tx.by_remote("task_base", task)? {
                    tx.store_new_comment(task, comment, asked)?;
                }
            }
            Ok(())
        })
    }

    /// Takes in the complete list of a task's comments. What it does not contain was deleted.
    pub fn apply_task_comments(
        &mut self,
        task: TaskId,
        comments: &[wire::Comment],
        asked: RequestNo,
    ) -> Result<()> {
        self.step(|tx| {
            let mut listed = HashSet::new();
            for comment in comments {
                listed.insert(tx.store_new_comment(task.0, comment, asked)?);
            }
            for lid in tx.unlisted("comment_base", task, &listed, asked)? {
                tx.forget_entity(Entity::Comment(CommentId(lid)), asked)?;
            }
            tx.mark_loaded(task, 1)
        })
    }

    /// Items of a task that an answer should have named, but did not.
    fn unlisted(
        &self,
        table: &str,
        task: TaskId,
        listed: &HashSet<i64>,
        asked: RequestNo,
    ) -> Result<Vec<i64>> {
        let sql = format!(
            "SELECT lid FROM {table}
             WHERE task = ?1 AND state = 1 AND fetched_no < ?2 AND acked_no < ?2"
        );
        let mut lids = column::<i64>(self.conn, &sql, [task.0, asked.number()])?;
        lids.retain(|lid| !listed.contains(lid));
        Ok(lids)
    }

    fn store_new_comment(
        &mut self,
        task: i64,
        comment: &wire::Comment,
        asked: RequestNo,
    ) -> Result<i64> {
        let lid = match self.by_remote("comment_base", &comment.id)? {
            Some(lid) => lid,
            None => {
                run(
                    self.conn,
                    "INSERT INTO comment_base(remote_id, task) VALUES (?1, ?2)",
                    params![comment.id.as_str(), task],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        self.store_comment(lid, task, comment, asked, false)?;
        Ok(lid)
    }

    fn store_comment(
        &mut self,
        lid: i64,
        task: i64,
        comment: &wire::Comment,
        asked: RequestNo,
        confirms: bool,
    ) -> Result<()> {
        if !confirms && !self.is_news("comment_base", lid, asked)? {
            return Ok(());
        }
        let old: Option<(i64, Option<String>)> = self
            .conn
            .prepare_cached("SELECT state, json FROM comment_base WHERE lid = ?1")?
            .query_row([lid], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let (state, old) = old.unwrap_or((UNKNOWN, None));
        let json = convert::merge_comment(old.as_deref(), comment)?;
        let text = |json: &str| -> Result<Option<String>> {
            Ok(serde_json::from_str::<wire::Comment>(json)?.text)
        };
        let edited = match &old {
            Some(old) => text(old)? != text(&json)?,
            None => false,
        };
        run(
            self.conn,
            "UPDATE comment_base SET state = 1, task = ?2, json = ?3, edited = edited OR ?4,
               fetched_no = ?5, acked_no = iif(?6, ?5, acked_no) WHERE lid = ?1",
            params![lid, task, json, edited, asked.number(), confirms],
        )?;
        self.work.comments.insert(lid);
        if state != PRESENT {
            // Answers to it may have come in first.
            let same_task = "SELECT lid FROM comment_base WHERE task = ?1 AND state = 1";
            self.work.comments.extend(column::<i64>(self.conn, same_task, [task])?);
        }
        Ok(())
    }

    /// Takes in files of any tasks, such as everything attached lately.
    pub fn apply_attachments(
        &mut self,
        files: &[wire::Attachment],
        asked: RequestNo,
    ) -> Result<()> {
        self.step(|tx| {
            for file in files {
                let Some(task) = convert::given(&file.task_id) else { continue };
                if let Some(task) = tx.by_remote("task_base", task)? {
                    tx.store_new_attachment(task, file, asked)?;
                }
            }
            Ok(())
        })
    }

    /// Takes in the complete list of a task's files, newest versions only.
    pub fn apply_task_attachments(
        &mut self,
        task: TaskId,
        files: &[wire::Attachment],
        asked: RequestNo,
    ) -> Result<()> {
        self.step(|tx| {
            let mut listed = HashSet::new();
            for file in files {
                listed.insert(tx.store_new_attachment(task.0, file, asked)?);
            }
            for lid in tx.unlisted("attachment_base", task, &listed, asked)? {
                tx.forget_entity(Entity::Attachment(model::AttachmentId(lid)), asked)?;
            }
            tx.mark_loaded(task, 2)
        })
    }

    fn store_new_attachment(
        &mut self,
        task: i64,
        file: &wire::Attachment,
        asked: RequestNo,
    ) -> Result<i64> {
        let lid = match self.by_remote("attachment_base", &file.id)? {
            Some(lid) => lid,
            None => {
                run(
                    self.conn,
                    "INSERT INTO attachment_base(remote_id, task) VALUES (?1, ?2)",
                    params![file.id.as_str(), task],
                )?;
                self.conn.last_insert_rowid()
            }
        };
        self.store_attachment(lid, task, file, asked, false)?;
        Ok(lid)
    }

    fn store_attachment(
        &mut self,
        lid: i64,
        task: i64,
        file: &wire::Attachment,
        asked: RequestNo,
        confirms: bool,
    ) -> Result<()> {
        if !confirms && !self.is_news("attachment_base", lid, asked)? {
            return Ok(());
        }
        let old: Option<String> =
            value(self.conn, "SELECT json FROM attachment_base WHERE lid = ?1", [lid])?.flatten();
        run(
            self.conn,
            "UPDATE attachment_base SET state = 1, task = ?2, json = ?3,
               fetched_no = ?4, acked_no = iif(?5, ?4, acked_no) WHERE lid = ?1",
            params![
                lid,
                task,
                convert::merge_attachment(old.as_deref(), file)?,
                asked.number(),
                confirms
            ],
        )?;
        self.work.attachments.insert(lid);
        Ok(())
    }

    /// Takes in the complete list of a task's approvals.
    pub fn apply_task_approvals(
        &mut self,
        task: TaskId,
        approvals: &[wire::Approval],
    ) -> Result<()> {
        self.step(|tx| {
            for approval in approvals {
                let sql = "SELECT task FROM approval WHERE remote_id = ?1 AND task != ?2";
                let elsewhere: Option<i64> =
                    value(tx.conn, sql, params![approval.id.as_str(), task.0])?;
                if let Some(other) = elsewhere {
                    tx.with_other_state(TaskId(other), |tx| {
                        run(
                            tx.conn,
                            "UPDATE approval SET json = NULL WHERE remote_id = ?1",
                            [approval.id.as_str()],
                        )?;
                        Ok(())
                    })?;
                }
            }
            tx.with_other_state(task, |tx| {
                for approval in approvals {
                    run(
                        tx.conn,
                        "INSERT INTO approval(remote_id, task, json) VALUES (?1, ?2, ?3)
                         ON CONFLICT(remote_id) DO UPDATE SET task = ?2, json = ?3",
                        params![
                            approval.id.as_str(),
                            task.0,
                            convert::merge_other(None, approval)?
                        ],
                    )?;
                }
                let have = collect(
                    tx.conn,
                    "SELECT lid, remote_id FROM approval WHERE task = ?1 AND json IS NOT NULL",
                    [task.0],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                )?;
                for (lid, remote) in have {
                    if !approvals.iter().any(|a| a.id.as_str() == remote) {
                        // The row stays, so that the id keeps its meaning if it comes back.
                        run(tx.conn, "UPDATE approval SET json = NULL WHERE lid = ?1", [lid])?;
                    }
                }
                Ok(())
            })?;
            tx.mark_loaded(task, 4)
        })
    }

    fn mark_loaded(&mut self, task: TaskId, bit: i64) -> Result<()> {
        self.with_other_state(task, |tx| {
            run(
                tx.conn,
                "UPDATE task_base SET loaded = loaded | ?2 WHERE lid = ?1",
                [task.0, bit],
            )?;
            Ok(())
        })
    }

    /// Notes the state of approvals and completeness before and after a step.
    fn with_other_state(
        &mut self,
        task: TaskId,
        f: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let before = other_state(self.conn, task)?;
        f(self)?;
        let after = other_state(self.conn, task)?;
        self.work.other_pairs.entry(task.0).or_insert((before, String::new())).1 = after;
        Ok(())
    }

    /// Compares a full list of a folder's tasks, with at least their ids and times, to what we
    /// have there. Changes nothing.
    pub fn compare_scan(&mut self, folder: FolderId, listed: &[wire::Task]) -> Result<ScanDiff> {
        self.settle()?;
        let have = collect(
            self.conn,
            "SELECT DISTINCT b.lid, b.remote_id, b.updated FROM folder_closure c
             JOIN task_home h ON h.folder = c.descendant JOIN task_base b ON b.lid = h.task
             WHERE c.ancestor = ?1 AND b.state = 1
               AND NOT EXISTS (
                 SELECT 1 FROM outbox o WHERE o.entity_kind = 0 AND o.entity = b.lid
                   AND o.state <= 4 AND (o.slot LIKE 'folder:%' OR o.slot LIKE 'parent:%'))",
            [folder.0],
            |row| Ok((row.get::<_, String>(1)?, row.get::<_, i64>(0)?)),
        )?;
        let mut missing: HashMap<String, i64> = have.into_iter().collect();
        let mut diff = ScanDiff::default();
        for task in listed {
            missing.remove(task.id.as_str());
            let known: Option<(i64, Option<i64>)> = self
                .conn
                .prepare_cached("SELECT state, updated FROM task_base WHERE remote_id = ?1")?
                .query_row([task.id.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            let listed_at = task.updated_date.map(|t| t.as_second());
            if !matches!(known, Some((PRESENT, updated)) if updated >= listed_at) {
                diff.fetch.push(task.id.clone());
            }
        }
        diff.missing =
            missing.into_iter().map(|(remote, lid)| (TaskId(lid), Id::from(remote))).collect();
        diff.missing.sort_by_key(|(id, _)| *id);
        Ok(diff)
    }

    /// Wrike answered 403 or 404 for a task that was asked for alone. The first time this is only
    /// noted. If it happens again at least ten minutes later, the task is removed; returns true.
    /// A task with unsettled edits is hidden, but its content is kept for the user's decision.
    pub fn report_missing(&mut self, task: TaskId, now: Timestamp) -> Result<bool> {
        self.step(|tx| {
            let since: Option<i64> =
                value(tx.conn, "SELECT missing_since FROM task_base WHERE lid = ?1", [task.0])?
                    .ok_or(StoreError::NotFound)?;
            match since {
                Some(since) if now.as_second() - since >= SECOND_LOOK.as_secs() => {
                    tx.purge(task)?;
                    Ok(true)
                }
                Some(_) => Ok(false),
                None => {
                    run(
                        tx.conn,
                        "UPDATE task_base SET missing_since = ?2 WHERE lid = ?1",
                        [task.0, now.as_second()],
                    )?;
                    Ok(false)
                }
            }
        })
    }

    /// Drops a task that is in none of the synced spaces any more. Returns false, and changes
    /// nothing, if it still is in one, or if edits of the user are not settled.
    pub fn remove_outside(&mut self, task: TaskId) -> Result<bool> {
        self.step(|tx| {
            tx.settle()?;
            let inside = exists(
                tx.conn,
                "SELECT 1 FROM task_home h JOIN folder_closure c ON c.descendant = h.folder
                 WHERE h.task = ?1 AND c.ancestor IN
                   (SELECT value FROM json_each((SELECT value FROM meta WHERE key = 'synced')))",
                [task.0],
            )?;
            if inside || tx.has_unsettled(task)? {
                return Ok(false);
            }
            tx.purge(task)?;
            Ok(true)
        })
    }

    fn has_unsettled(&self, task: TaskId) -> Result<bool> {
        exists(
            self.conn,
            "SELECT 1 FROM outbox_target x JOIN outbox o ON o.seq = x.seq
             WHERE x.kind = 0 AND x.lid = ?1 AND o.state <= 4",
            [task.0],
        )
    }

    fn purge(&mut self, task: TaskId) -> Result<()> {
        let keep = self.has_unsettled(task)?;
        run(
            self.conn,
            "UPDATE task_base SET state = ?2, refetch = 0, json = iif(?3, json, NULL),
               fetched_no = ?4 WHERE lid = ?1",
            // Answers to requests that are still on their way must not bring it back.
            params![task.0, GONE, keep, RequestNo(self.requests).number()],
        )?;
        self.work.tasks.insert(task.0);
        Ok(())
    }

    /// How far a feed was read, or any other notes of the sync engine. Commit it together with
    /// the rows it stands for.
    pub fn set_feed(&mut self, name: &str, state: &str) -> Result<()> {
        run(
            self.conn,
            "INSERT INTO feed VALUES (?1, ?2) ON CONFLICT(name) DO UPDATE SET state = ?2",
            [name, state],
        )?;
        Ok(())
    }

    /// Small state of the interface. The value is JSON owned by the caller.
    pub fn save_local(&mut self, key: &str, value: &str) -> Result<()> {
        run(
            self.conn,
            "INSERT INTO local_value VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            [key, value],
        )?;
        Ok(())
    }
}

/// Approvals and completeness of a task as comparable text.
fn other_state(conn: &Connection, task: TaskId) -> Result<String> {
    let complete = view::is_complete(conn, task)?;
    let approvals = column::<String>(
        conn,
        "SELECT json FROM approval WHERE task = ?1 AND json IS NOT NULL ORDER BY lid",
        [task.0],
    )?;
    Ok(format!("{complete} {}", approvals.join(" ")))
}

fn mismatch(entry: &Entry) -> StoreError {
    StoreError::Damaged(format!("the answer does not fit edit {}", entry.id.0))
}

/// Replaces one id by another wherever an edit names it.
fn retarget(edit: &mut Edit, from: Entity, to: Entity) {
    match (from, to) {
        (Entity::Task(from), Entity::Task(to)) => {
            let swap = |id: &mut TaskId| {
                if *id == from {
                    *id = to;
                }
            };
            match edit {
                Edit::CreateTask(new) => new.parent.iter_mut().for_each(swap),
                Edit::DeleteTask(task)
                | Edit::RestoreTask(task)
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
                | Edit::AddComment { task, .. }
                | Edit::AddAttachment { task, .. } => swap(task),
                Edit::AddParent(a, b)
                | Edit::RemoveParent(a, b)
                | Edit::MoveNextTo { task: a, anchor: b, .. }
                | Edit::AddLink { predecessor: a, successor: b, .. } => {
                    swap(a);
                    swap(b);
                }
                Edit::ChangeLink { .. }
                | Edit::RemoveLink(_)
                | Edit::ChangeComment { .. }
                | Edit::DeleteComment(_) => {}
            }
        }
        (Entity::Link(from), Entity::Link(to)) => {
            if let Edit::ChangeLink { link, .. } | Edit::RemoveLink(link) = edit
                && *link == from
            {
                *link = to;
            }
        }
        (Entity::Comment(from), Entity::Comment(to)) => match edit {
            Edit::ChangeComment { comment, .. } | Edit::DeleteComment(comment)
                if *comment == from =>
            {
                *comment = to;
            }
            Edit::AddComment { reply_to: Some(root), .. } if *root == from => *root = to,
            _ => {}
        },
        _ => {}
    }
}
