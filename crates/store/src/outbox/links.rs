//! Links that go with a deleted task and come back with it.
//!
//! Wrike cuts the links of a task that is deleted, and restoring the task does not bring them back.
//! So every deletion has a list of the links that it cuts, in the table `cut_link`. Undoing that
//! deletion makes those again, and no others. In Wrike they are new links, here they are the old
//! ones.

use jiff::Timestamp;
use model::{Edit, EditId, Link, LinkId, TaskId};
use rusqlite::params;

use super::subject::Subject;
use crate::error::Result;
use crate::intent::{Entity, Entry, IntentState, Returns, Slot, entries};
use crate::record::{self, column, exists, run};
use crate::tree::goes_along;
use crate::tx::Tx;
use crate::view::View;

/// Whether the deletion `d` has cut the link of a row `c`, and not somebody else. If it took a
/// subtask along, but Wrike has shown that one since, nobody can tell.
const IS_SURE: &str = "(c.is_sure AND (c.is_undone OR d.state IN (1, 2) OR d.state = 5 AND (
    c.went = d.entity OR NOT EXISTS (
      SELECT 1 FROM task_base own JOIN task_base top ON top.lid = d.entity
      WHERE own.lid = c.went AND own.state = 1 AND own.fetched_no > top.acked_no))))";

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

    /// Notes which links a deletion cuts: those of the task and of all that goes along with it.
    /// `is_sure` is set when the deletion leaves. Everything that the user did to the task before
    /// has arrived then, and the engine has just read it. A link that could not be read for long is
    /// most likely there. The list from when the user made the deletion only counts if it never
    /// leaves, because somebody else has deleted the task first.
    pub(super) fn note_links_that_go(&self, deletion: &Entry, is_sure: bool) -> Result<()> {
        let Edit::DeleteTask(task) = deletion.edit else { return Ok(()) };
        // The task was there, so whatever an earlier deletion cut is made up for.
        run(
            self.conn,
            "DELETE FROM cut_link WHERE is_undone = 0 AND deletion IN
               (SELECT seq FROM outbox WHERE entity_kind = 0 AND entity = ?1 AND slot = 'exists')",
            [task.0],
        )?;
        for went in goes_along(self.conn, task)? {
            run(
                self.conn,
                "INSERT OR IGNORE INTO cut_link(link, deletion, went, is_sure)
                 SELECT lid, ?1, ?2, ?3 FROM link_base
                 WHERE (state = 1 OR refetch = 1) AND (predecessor = ?2 OR successor = ?2)",
                params![deletion.id.0, went.0, is_sure],
            )?;
        }
        Ok(())
    }

    /// Wrike has not carried out a deletion that has left. If the task goes without it now, that was
    /// somebody else.
    pub(super) fn has_cut_nothing(&self, deletion: &Entry) -> Result<()> {
        let sql = "UPDATE cut_link SET is_sure = 0 WHERE deletion = ?1 AND is_undone = 0";
        run(self.conn, sql, [deletion.id.0]).map(|_| ())
    }

    /// This link is not to come back any more.
    pub(super) fn forget_cut(&self, entity: Entity) -> Result<()> {
        if let Entity::Link(link) = entity {
            run(self.conn, "DELETE FROM cut_link WHERE link = ?1", [link.0])?;
        }
        Ok(())
    }

    /// A task has come back from the recycle bin, and the user did not restore it. It can have been a
    /// colleague, who decides about its links from now on, a folder that the user has restored, or
    /// an answer that was out of date. So the user is asked about its links. A deletion that has not
    /// left yet says nothing about that. Call it before its parent tasks change.
    pub(crate) fn came_back(&self, task: i64) -> Result<()> {
        let is_by_user = "WITH RECURSIVE up(lid) AS (
                            VALUES (?1)
                            UNION SELECT p.lid FROM up JOIN subtask s ON s.child = up.lid
                              JOIN task_base p ON p.remote_id = s.parent)
                          SELECT 1 FROM up WHERE (
                            SELECT o.edit ->> '$.RestoreTask' FROM outbox o
                            WHERE o.entity_kind = 0 AND o.entity = up.lid AND o.slot = 'exists'
                              AND o.state NOT IN (8, 9)
                              AND (o.state != 0 OR o.edit ->> '$.RestoreTask' IS NOT NULL)
                            ORDER BY o.seq DESC LIMIT 1) IS NOT NULL";
        if exists(self.conn, is_by_user, [task])? {
            return Ok(());
        }
        run(
            self.conn,
            "UPDATE cut_link SET is_sure = 0 WHERE deletion IN
               (SELECT seq FROM outbox WHERE entity_kind = 0 AND entity = ?1 AND slot = 'exists')",
            [task],
        )?;
        // Two deletions that left together may both have the link on their lists.
        run(
            self.conn,
            "UPDATE cut_link SET is_sure = 0
             WHERE link IN (SELECT lid FROM link_base WHERE predecessor = ?1 OR successor = ?1)
               AND (is_undone OR EXISTS (SELECT 1 FROM cut_link same
                                         WHERE same.link = cut_link.link AND same.went = ?1))",
            [task],
        )?;
        Ok(())
    }

    /// Wrike has a link between two tasks, so none that waits has to come back there. One that is
    /// about to be made finds out itself. `is_own` says that this is the one.
    pub(crate) fn are_linked(&self, link: i64, ends: [i64; 2], is_own: bool) -> Result<()> {
        if is_own {
            let sql = "DELETE FROM cut_link WHERE is_undone = 1 AND link = ?1";
            run(self.conn, sql, [link])?;
        }
        run(
            self.conn,
            "DELETE FROM cut_link WHERE is_undone = 1
               AND link IN (SELECT lid FROM link_base WHERE (predecessor, successor) = (?1, ?2)
                            UNION SELECT lid FROM link_base
                              WHERE (predecessor, successor) = (?2, ?1))
               AND 2 = (SELECT count(*) FROM task_base WHERE lid IN (?1, ?2) AND state = 1)
               AND NOT EXISTS (SELECT 1 FROM outbox o
                 WHERE o.entity_kind = 1 AND o.entity = link AND o.returns AND o.state <= 4)",
            ends,
        )?;
        Ok(())
    }

    /// Makes the links again that the deletions of some tasks have cut, if those tasks are there
    /// again. A link whose other end is still deleted waits until that one comes back as well.
    pub(super) fn bring_links_back(
        &mut self,
        tasks: &[TaskId],
        batch: i64,
        now: Timestamp,
    ) -> Result<()> {
        self.settle()?;
        let mut links = Vec::new();
        for task in tasks {
            if record::record(self.conn, task.0)?.is_none() {
                continue;
            }
            let sql = format!(
                "UPDATE cut_link AS c SET is_undone = 1,
                   is_sure = (SELECT {IS_SURE} FROM outbox d WHERE d.seq = c.deletion)
                 WHERE is_undone = 0 AND deletion IN (SELECT seq FROM outbox
                   WHERE entity_kind = 0 AND entity = ?1 AND slot = 'exists' AND state IN (1, 2, 5))
                 RETURNING link"
            );
            links.extend(column::<i64>(self.conn, &sql, [task.0])?);
            // Its subtasks come back with it.
            for task in goes_along(self.conn, *task)? {
                let sql = "SELECT link FROM cut_link WHERE is_undone = 1 AND link IN
                             (SELECT lid FROM link_base WHERE predecessor = ?1 OR successor = ?1)";
                links.extend(column::<i64>(self.conn, sql, [task.0])?);
            }
        }
        links.sort_unstable();
        links.dedup();
        for link in links {
            let sql = "SELECT lid, predecessor, successor, kind, lag FROM link_base WHERE lid = ?1";
            for link in record::collect(self.conn, sql, [link], record::read_link)? {
                if self.is_missing(&link)? {
                    self.make_link_again(&link, batch, now)?;
                    self.settle()?;
                }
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
                   SELECT 1 WHERE (SELECT max(id) FROM up) > (
                     SELECT max(d.batch) FROM cut_link c JOIN outbox d ON d.seq = c.deletion
                     WHERE c.link = ?2)";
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
        let sure = format!(
            "SELECT 1 FROM cut_link c JOIN outbox d ON d.seq = c.deletion
             WHERE c.link = ?1 AND {IS_SURE}"
        );
        new.returns = match exists(self.conn, &sure, [link.id.0])? {
            true => Returns::Yes,
            false => Returns::InDoubt,
        };
        let sql = "UPDATE outbox SET returns = ?2 WHERE seq = ?1";
        run(self.conn, sql, [new.id.0, new.returns.code()])?;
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
        goes_along(self.conn, task)
    }

    /// Whether the user has changed something new since it was made.
    pub fn is_changed(&self, create: EditId) -> Result<bool> {
        let sql = "SELECT 1 FROM outbox made JOIN outbox o
                     ON o.entity_kind = made.entity_kind AND o.entity = made.entity
                   WHERE made.seq = ?1 AND o.seq > made.seq AND o.state NOT IN (8, 9)";
        exists(self.conn, sql, [create.0])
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
