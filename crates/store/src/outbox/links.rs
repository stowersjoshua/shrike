//! Links that go with a deleted task and come back with it.
//!
//! Wrike cuts the links of a task that is deleted, and restoring the task does not bring them back.
//! So a deletion notes which links it takes along when it leaves. Undoing it makes them again. In
//! Wrike those are new links, here they are the old ones.

use std::collections::BTreeSet;

use jiff::Timestamp;
use model::{Edit, EditId, Link, LinkId, TaskId};
use rusqlite::params;

use super::subject::Subject;
use crate::error::Result;
use crate::intent::{Entity, Entry, IntentState, Returns, Slot, entries};
use crate::project::PRESENT;
use crate::record::{self, column, exists, run};
use crate::tx::{Tx, descendants};
use crate::view::View;

/// Whether the deletion that a link has gone with still holds: it is on its way, or it has arrived and
/// the task is not back. Otherwise the mark says nothing about a link that is there.
const STILL_CUT: &str = "EXISTS (SELECT 1 FROM outbox d
    WHERE d.seq = link_base.cut AND (d.state IN (1, 2) OR d.state = 5 AND NOT EXISTS (
      SELECT 1 FROM task_base t WHERE t.lid = d.entity AND t.state = 1)))";

/// The tasks that some edits delete or restore.
pub(super) fn tasks_that_came_or_went(edits: &[Entry]) -> Vec<TaskId> {
    let there = edits.iter().filter(|edit| edit.slot == Slot::Exists);
    let tasks = there.filter_map(|edit| match edit.entity {
        Entity::Task(task) => Some(task),
        _ => None,
    });
    let mut tasks: Vec<TaskId> = tasks.collect();
    tasks.sort_unstable();
    tasks.dedup();
    tasks
}

impl Tx<'_> {
    /// The tasks of an edit that are still to be restored.
    pub(super) fn coming_back(&self, entry: &Entry) -> Result<Vec<TaskId>> {
        let sql = "SELECT x.lid FROM outbox_target x
                   JOIN outbox o ON o.entity_kind = 0 AND o.entity = x.lid
                   WHERE x.seq = ?1 AND x.kind = 0 AND o.slot = 'exists' AND o.state = 0";
        let tasks = column::<i64>(self.conn, sql, [entry.id.0])?;
        Ok(tasks.into_iter().map(TaskId).collect())
    }

    /// A deletion leaves now. Everything that the user did to the task before has arrived, and the
    /// engine has just read it, so what is there now is what Wrike cuts. That includes the links of
    /// its subtasks, which go with it. One that is still in doubt could not be read for long, and
    /// most likely it is there.
    pub(super) fn note_links_that_go(&mut self, deletion: &Entry) -> Result<()> {
        let Edit::DeleteTask(task) = deletion.edit else { return Ok(()) };
        for task in self.goes_along(task)? {
            // One that another deletion has taken along already stays with that one.
            let sql = format!(
                "UPDATE link_base SET cut = ?1
                 WHERE (state = ?3 OR refetch = 1) AND (predecessor = ?2 OR successor = ?2)
                   AND NOT {STILL_CUT}"
            );
            run(self.conn, &sql, [deletion.id.0, task, PRESENT])?;
        }
        Ok(())
    }

    /// A task and all that is below it in Wrike. Some of that is not shown: subtasks that the user is
    /// about to delete as well, and those that have come back and were not read since.
    fn goes_along(&self, task: TaskId) -> Result<BTreeSet<i64>> {
        let hidden: Vec<(i64, i64)> = record::collect(
            self.conn,
            "SELECT t.lid, parent.lid FROM task_base t
             JOIN json_each(t.json, '$.superTaskIds') told
             JOIN task_base parent ON parent.remote_id = told.value
             WHERE t.state != ?1 OR t.lid IN (SELECT entity FROM outbox
               WHERE entity_kind = 0 AND slot = 'exists' AND state <= 2)",
            [PRESENT],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        let mut found = descendants(self.conn, [task.0])?;
        loop {
            let is_new = |(id, parent): &&(i64, i64)| found.contains(parent) && !found.contains(id);
            let below: Vec<i64> = hidden.iter().filter(is_new).map(|(id, _)| *id).collect();
            if below.is_empty() {
                return Ok(found);
            }
            found.extend(descendants(self.conn, below)?);
        }
    }

    /// Wrike has not carried out a deletion that has left. So it has cut nothing, but another one
    /// can have taken the same links.
    pub(super) fn has_cut_nothing(&mut self, deletion: &Entry) -> Result<()> {
        let Edit::DeleteTask(_) = deletion.edit else { return Ok(()) };
        let mut links = record::collect(
            self.conn,
            "SELECT lid, predecessor, successor, kind, lag FROM link_base
             WHERE cut = ?1 AND 2 = (SELECT count(*) FROM task_base t
               WHERE t.lid IN (predecessor, successor) AND t.state = 1)",
            [deletion.id.0],
            record::read_link,
        )?;
        let others = entries(
            self.conn,
            "WHERE o.entity_kind = 0 AND o.slot = 'exists' AND o.seq != ?1
               AND (o.state IN (1, 2) OR o.state = 5 AND NOT EXISTS (
                 SELECT 1 FROM task_base t WHERE t.lid = o.entity AND t.state = 1))",
            [deletion.id.0],
        )?;
        for other in others {
            let Edit::DeleteTask(task) = other.edit else { continue };
            let family = self.goes_along(task)?;
            let is_taken = |link: &mut Link| {
                family.contains(&link.predecessor.0) || family.contains(&link.successor.0)
            };
            for link in links.extract_if(.., is_taken) {
                let sql = "UPDATE link_base SET cut = ?2 WHERE lid = ?1";
                run(self.conn, sql, [link.id.0, other.id.0])?;
            }
        }
        for link in links {
            self.forget_cut(Entity::Link(link.id))?;
        }
        Ok(())
    }

    /// The user does not want this link back any more.
    pub(super) fn forget_cut(&self, entity: Entity) -> Result<()> {
        if let Entity::Link(link) = entity {
            run(self.conn, "UPDATE link_base SET cut = NULL WHERE lid = ?1", [link.0])?;
        }
        Ok(())
    }

    /// Makes the links again that went with some tasks, if those are there again. A link whose
    /// other end is still deleted has to wait until that one comes back as well.
    pub(super) fn bring_links_back(
        &mut self,
        tasks: &[TaskId],
        batch: i64,
        now: Timestamp,
    ) -> Result<()> {
        self.settle()?;
        let mut links = Vec::new();
        let mut is_any_back = false;
        for task in tasks {
            if record::record(self.conn, task.0)?.is_none() {
                continue;
            }
            is_any_back = true;
            links.extend(record::collect(
                self.conn,
                "SELECT l.lid, l.predecessor, l.successor, l.kind, l.lag
                 FROM link_base l JOIN outbox d ON d.seq = l.cut
                 WHERE l.cut IS NOT NULL
                   AND (l.predecessor = ?1 OR l.successor = ?1
                     OR d.entity_kind = 0 AND d.entity = ?1)",
                [task.0],
                record::read_link,
            )?);
        }
        if is_any_back {
            // These would be back already, but for a task that was not there. It can be a subtask
            // of one that comes back now.
            links.extend(record::collect(
                self.conn,
                "SELECT l.lid, l.predecessor, l.successor, l.kind, l.lag FROM link_base l
                 WHERE l.cut IS NOT NULL AND EXISTS (SELECT 1 FROM outbox o
                   WHERE o.entity_kind = 1 AND o.entity = l.lid AND o.returns = 1 AND o.state = 9)",
                [],
                record::read_link,
            )?);
        }
        links.sort_by_key(|link| link.id);
        links.dedup_by_key(|link| link.id);
        for link in links {
            if self.is_missing(&link)? {
                self.make_link_again(&link, batch, now)?;
                self.settle()?;
            }
        }
        Ok(())
    }

    /// Whether a link that a deletion has cut has to be made again now.
    fn is_missing(&self, link: &Link) -> Result<bool> {
        let entity = Entity::Link(link.id);
        // It is about to be made, or the user has removed it before that.
        if self.own_create(entity)?.is_some() {
            return Ok(false);
        }
        let (kind, lid) = entity.code();
        // A colleague can have restored the task, and Wrike the link with it.
        let is_there = format!(
            "SELECT 1 FROM link_base WHERE lid = ?1 AND state = ?2 AND refetch = 0 AND NOT {STILL_CUT}"
        );
        if exists(self.conn, &is_there, [lid, PRESENT])? {
            return Ok(false);
        }
        let made = entries(self.conn, "WHERE o.entity_kind = ?1 AND o.entity = ?2", [kind, lid])?;
        let by_user = made.iter().rfind(|e| e.creates() && e.returns == Returns::No);
        if let Some(made) = by_user
            && !self.in_force(made)?
            && self.was_undone_since_cut(made)?
        {
            // The user took that back while the task was away.
            return Ok(false);
        }
        let ends = [link.predecessor.0, link.successor.0];
        let linked = "SELECT 1 FROM link WHERE lid != ?3
                        AND ((predecessor, successor) = (?1, ?2)
                          OR (predecessor, successor) = (?2, ?1))";
        if exists(self.conn, linked, [ends[0], ends[1], lid])? {
            return Ok(false);
        }
        for end in ends {
            if self.is_deleted_by_user(TaskId(end))? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the last undo or redo of making a link came after the deletion that has cut it. If it
    /// was before, the link was there in spite of it, for example because of an open question.
    fn was_undone_since_cut(&self, made: &Entry) -> Result<bool> {
        let sql = "WITH RECURSIVE up(id) AS (
                     SELECT undone_by FROM batch WHERE id = ?1
                     UNION ALL SELECT b.undone_by FROM batch b JOIN up u ON b.id = u.id)
                   SELECT 1 FROM link_base l JOIN outbox d ON d.seq = l.cut
                   WHERE l.lid = ?2 AND d.batch < (SELECT max(id) FROM up)";
        exists(self.conn, sql, [made.batch, made.entity.code().1])
    }

    /// Whether a task is not there because the user has deleted it. Not if it went with another
    /// one, because then it comes back with that.
    fn is_deleted_by_user(&self, task: TaskId) -> Result<bool> {
        if exists(self.conn, "SELECT 1 FROM task WHERE lid = ?1", [task.0])? {
            return Ok(false);
        }
        let there = entries(
            self.conn,
            "WHERE o.entity_kind = 0 AND o.entity = ?1 AND o.slot = 'exists'
               AND o.state NOT IN (8, 9)",
            [task.0],
        )?;
        // A deletion that was never sent was not needed, because the task had gone with another one.
        let went_along = |last: &Entry| last.attempts == 0 && !last.state.is_live();
        Ok(there
            .last()
            .is_some_and(|last| matches!(last.edit, Edit::DeleteTask(_)) && !went_along(last)))
    }

    fn make_link_again(&mut self, link: &Link, batch: i64, now: Timestamp) -> Result<()> {
        let entity = Entity::Link(link.id);
        // In case that Wrike still has the old one, that is a stranger from now on. If it shows up,
        // the look before the new one is made finds it, and the two become one.
        let old = "SELECT remote_id FROM link_base WHERE lid = ?1 AND remote_id IS NOT NULL";
        if let Some(remote) = record::value::<String>(self.conn, old, [link.id.0])? {
            let sql = "UPDATE link_base SET remote_id = NULL WHERE lid = ?1";
            run(self.conn, sql, [link.id.0])?;
            let sql = "INSERT INTO link_base(remote_id, state, fetched_no, acked_no, refetch,
                         predecessor, successor, kind, lag)
                       SELECT ?2, 3, fetched_no, acked_no, refetch, predecessor, successor, kind, lag
                       FROM link_base WHERE lid = ?1";
            run(self.conn, sql, params![link.id.0, remote])?;
        }
        let sql = "UPDATE link_base SET state = 0, refetch = 0, fetched_no = 0, acked_no = 0
                   WHERE lid = ?1";
        run(self.conn, sql, [link.id.0])?;
        self.work.links.insert(link.id.0);
        self.settle()?;

        let Link { predecessor, successor, kind, lag, .. } = *link;
        let edit = Edit::AddLink { predecessor, successor, kind, lag };
        let subject = Subject { entity, own: vec![predecessor, successor], needs: Vec::new() };
        let mut new = self.write_entry(&edit, &subject, batch, now, None)?;
        run(self.conn, "UPDATE outbox SET returns = 1 WHERE seq = ?1", [new.id.0])?;
        new.returns = Returns::Yes;
        self.combine(&new)?;
        self.touch(&new)
    }

    /// The undo that made these links again is undone. Those that Wrike does not have yet go with
    /// their task, and it cuts the others itself.
    pub(super) fn let_links_go(&mut self, links: &[Entry], batch: i64) -> Result<()> {
        self.settle()?;
        for link in links {
            let link = crate::intent::entry(self.conn, link.id)?;
            let Edit::AddLink { predecessor, successor, .. } = link.edit else { continue };
            if link.state.is_unsent()
                && (self.is_deleted_by_user(predecessor)? || self.is_deleted_by_user(successor)?)
            {
                self.cancel(&link, batch)?;
            }
        }
        Ok(())
    }

    /// Gives up links that were to come back, without a question. If that is because a task is not
    /// there, they can still come back with that one. `is_replaced` says that something else has
    /// taken their place, so that they never do.
    pub fn drop_links(&mut self, edits: &[EditId], is_replaced: bool) -> Result<()> {
        self.step(|tx| {
            for id in edits {
                let live = [IntentState::Queued, IntentState::Uncertain];
                let entry = tx.expect(*id, &live, IntentState::Discarded)?;
                if is_replaced {
                    tx.forget_cut(entry.entity)?;
                }
                tx.discard(&entry)?;
                tx.discard_new(entry.entity)?;
            }
            Ok(())
        })
    }

    /// Whether Wrike has another link from the one task to the other. Then a link that is still to
    /// be made is not shown, because it will turn out to be that one.
    pub(crate) fn has_other(&self, link: &Link) -> Result<bool> {
        let sql = "SELECT 1 FROM link_base
                   WHERE predecessor = ?1 AND successor = ?2 AND state = 1 AND lid != ?3";
        exists(self.conn, sql, [link.predecessor.0, link.successor.0, link.id.0])
    }

    /// The other half of [`Self::has_other`]: a link in Wrike has changed, so look again at those
    /// that are still to be made between its tasks.
    pub(crate) fn links_like(&mut self, id: i64) -> Result<()> {
        let sql = "SELECT o.entity FROM link_base l
                   JOIN outbox_target a ON a.kind = 0 AND a.lid = l.predecessor
                   JOIN outbox_target b ON b.kind = 0 AND b.lid = l.successor AND b.seq = a.seq
                   JOIN outbox o ON o.seq = a.seq
                   WHERE l.lid = ?1 AND o.entity_kind = 1 AND o.entity != ?1 AND o.state <= 2";
        for other in column::<i64>(self.conn, sql, [id])? {
            // Of two that are both still to be made, neither says anything about the other.
            if self.own_create(Entity::Link(LinkId(id)))?.is_none() {
                self.work.links.insert(other);
            }
        }
        Ok(())
    }
}

impl View<'_> {
    /// A task, and all that goes along when it is deleted.
    pub fn goes_along(&self, task: TaskId) -> Result<Vec<TaskId>> {
        let mut cache = self.lookups()?;
        let tasks = Tx::new(self.conn, &mut cache, 0).goes_along(task)?;
        Ok(tasks.into_iter().map(TaskId).collect())
    }

    /// Links of some tasks that may be gone or not.
    pub fn doubtful_links(&self, tasks: &[TaskId]) -> Result<Vec<LinkId>> {
        let mut links = Vec::new();
        for task in tasks {
            let sql = "SELECT lid FROM link_base
                       WHERE (predecessor = ?1 OR successor = ?1) AND refetch = 1
                         AND remote_id IS NOT NULL";
            links.extend(column::<i64>(self.conn, sql, [task.0])?.into_iter().map(LinkId));
        }
        Ok(links)
    }
}
