//! Links that go with a deleted task and come back with it.
//!
//! Wrike cuts the links of a task that is deleted, and restoring the task does not bring them back.
//! So every deletion has a list of the links that it cuts, in the table `cut_link`. Restoring the
//! task makes those again, and no others, as soon as both tasks of a link are there. In Wrike they
//! are new links, here they are the old ones.
//!
//! A link that nobody wants moves tasks. So one is only made without a question if it is known that
//! nobody else had a hand in it. [`View::comeback`] is the only place that decides this. The rest of
//! this file collects what it has to know.

use jiff::Timestamp;
use model::{Edit, EditId, Link, LinkId, TaskId};
use rusqlite::{Connection, params};

use super::subject::Subject;
use crate::error::Result;
use crate::intent::{Entity, Entry, IntentState, Returns, entries, entry, folded};
use crate::project::{GONE, IN_BIN, PRESENT};
use crate::record::{self, collect, column, exists, link_kind_code, run};
use crate::tree::goes_along;
use crate::tx::Tx;
use crate::view::View;

/// The links of the task `?1`.
const ITS_LINKS: &str = "(SELECT lid FROM link_base WHERE predecessor = ?1
                          UNION SELECT lid FROM link_base WHERE successor = ?1)";

/// An edit that deletes a task.
const IS_DELETION: &str =
    "entity_kind = 0 AND slot = 'exists' AND edit ->> '$.DeleteTask' IS NOT NULL";

/// What to do about a link that is to come back with its task and that Wrike does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comeback {
    /// It is certain that the user's own deletion has cut it, and nobody else.
    Make,
    /// Something about that is not known.
    Ask,
    /// The deletion never reached Wrike, so it has cut nothing.
    Forget,
}

impl View<'_> {
    /// Whether a link may be made again without a question. `looked` is when Wrike was last seen
    /// not to have it.
    ///
    /// All of this has to be known, or else the user is asked:
    /// - The link was there when the deletion left, which the engine has just read.
    /// - Wrike itself has answered that this deletion took one of the link's own two tasks away.
    ///   What goes along with a deleted task is never confirmed.
    /// - Wrike itself has answered that the user brought this task back after that.
    /// - Nobody else was seen to restore one of the tasks or to link them, see [`Tx::doubt_links`].
    /// - Whenever both tasks were there since, it was only for a moment: until the user deleted one of
    ///   them again, or until now. When a deletion of the other task was made says nothing about
    ///   that, because it can leave much later, so it is Wrike's answer that counts. A link does not tell when it was made or removed, so in a longer
    ///   time somebody can have done both unseen. A look from before the user brought the task back
    ///   says that somebody has set the clock while the application was closed.
    pub fn comeback(&self, link: EditId, looked: Timestamp) -> Result<Comeback> {
        let edit = entry(self.conn, link)?;
        if edit.returns != Returns::Yes {
            return Ok(Comeback::Make);
        }
        let sql = "WITH cut AS (
                     SELECT d.seq, d.entity, d.answered, c.is_doubtful, l.predecessor, l.successor
                     FROM cut_link c JOIN outbox d ON d.seq = c.deletion
                     JOIN link_base l ON l.lid = c.link
                     WHERE c.link = ?1 AND c.undo IS NOT NULL),
                   back AS (
                     SELECT seq, entity, answered FROM outbox
                     WHERE entity_kind = 0 AND slot = 'exists' AND answered > 0
                       AND edit ->> '$.RestoreTask' IS NOT NULL)
                   SELECT 1 FROM cut d JOIN back r ON r.entity = d.entity AND r.seq > d.seq
                   WHERE NOT d.is_doubtful AND d.answered > 0
                     AND d.entity IN (d.predecessor, d.successor)
                     AND NOT EXISTS (
                       SELECT 1 FROM outbox x
                       WHERE x.entity_kind = 0 AND x.entity IN (d.predecessor, d.successor)
                         AND x.slot = 'exists' AND x.state IN (1, 2, 5)
                         AND x.edit ->> '$.DeleteTask' IS NOT NULL
                         AND iif(x.entity = d.entity, x.seq > d.seq,
                           x.answered IS NULL OR x.answered > (
                             SELECT min(f.answered) FROM back f
                             WHERE f.entity = d.entity AND f.seq > d.seq))
                         AND NOT EXISTS (
                           SELECT 1 FROM back WHERE back.entity IN (d.predecessor, d.successor)
                             AND x.answered BETWEEN back.answered AND back.answered + ?3))
                     AND EXISTS (
                       SELECT 1 FROM back WHERE back.entity IN (d.predecessor, d.successor)
                         AND ?2 BETWEEN back.answered - ?4 AND back.answered + ?3)";
        let lid = edit.entity.code().1;
        if exists(self.conn, sql, [lid, looked.as_second(), A_MOMENT, CORRECTED])? {
            return Ok(Comeback::Make);
        }
        let sql = "SELECT 1 FROM cut_link c JOIN outbox d ON d.seq = c.deletion
                   WHERE c.link = ?1 AND c.undo IS NOT NULL
                   GROUP BY c.link HAVING min(d.answered IS 0 AND NOT c.is_doubtful)";
        Ok(if exists(self.conn, sql, [lid])? { Comeback::Forget } else { Comeback::Ask })
    }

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

/// In seconds. See [`View::comeback`].
const A_MOMENT: i64 = 10 * 60;
/// In seconds. The engine takes smaller steps of the clock for corrections, and moves no times.
const CORRECTED: i64 = 10;

impl Tx<'_> {
    /// Notes which links a deletion cuts: those of the task and of all that goes along with it. This
    /// happens when the user makes it, in case that somebody else deletes the task first, and again
    /// when it leaves. Then everything that the user did to the task before has arrived, and the
    /// engine has just read it. A link that could not be read for long is most likely there. If the
    /// deletion goes for the second time, somebody else may have restored the task since the first, so
    /// a link that is missing by now can have been cut then.
    pub(super) fn note_links_that_go(&self, deletion: &Entry) -> Result<()> {
        let Edit::DeleteTask(task) = deletion.edit else { return Ok(()) };
        let sql = "DELETE FROM cut_link WHERE undo IS NULL AND deletion = ?1
                     AND NOT (is_doubtful AND ?2)";
        run(self.conn, sql, params![deletion.id.0, deletion.sent_upto.is_some()])?;
        for went in goes_along(self.conn, task)? {
            run(
                self.conn,
                "INSERT INTO cut_link(link, deletion, is_doubtful)
                 SELECT lid, ?2, state != 1 OR refetch FROM link_base
                 WHERE (state = 1 OR refetch = 1) AND (predecessor = ?1 OR successor = ?1)
                 ON CONFLICT DO UPDATE SET is_doubtful = excluded.is_doubtful WHERE undo IS NULL",
                [went.0, deletion.id.0],
            )?;
        }
        Ok(())
    }

    /// The user brings a task back, and so the links that went with it the last time. An answer to a
    /// question about a deletion counts as a deletion made at that time. If the last time was a redo,
    /// the ones that did not come back in between count as well. Also those to it that went with
    /// another task, if that one is still away: they come back when it does.
    pub(super) fn want_links_back(&mut self, restore: &Entry) -> Result<()> {
        let Edit::RestoreTask(task) = restore.edit else { return Ok(()) };
        let sql = format!(
            "WITH RECURSIVE chain(id) AS (
               SELECT * FROM (SELECT batch FROM outbox
                 WHERE {IS_DELETION} AND entity = ?1 AND state IN (1, 2, 5)
                 ORDER BY max(batch, ifnull(insisted, 0)) DESC, insisted_no DESC, seq DESC LIMIT 1)
               UNION ALL SELECT b.id FROM batch b JOIN chain ON b.undone_by = chain.id)
             UPDATE cut_link SET undo = ?2 WHERE deletion IN (
               SELECT seq FROM outbox
                 WHERE {IS_DELETION} AND entity = ?1 AND state IN (1, 2, 5)
                   AND batch IN (SELECT id FROM chain)
               UNION ALL SELECT seq FROM outbox
                 WHERE {IS_DELETION} AND entity != ?1 AND state IN (1, 2, 5)
                   AND link IN {ITS_LINKS}
                   AND NOT EXISTS (SELECT 1 FROM task WHERE lid = entity))
             RETURNING link"
        );
        let links = column::<i64>(self.conn, &sql, [task.0, restore.batch])?;
        self.work.links_back.extend(links);
        Ok(())
    }

    /// The user undoes `token` with `batch`, and so takes deletions back, also if somebody else has
    /// brought the tasks back already. One that was to be sent once more can have arrived before
    /// that, and was undone by somebody else.
    ///
    /// If `token` is an undo or a redo itself, this can be about a deletion further down. Each redo
    /// deletes the task anew, but a link that had not come back in between was cut by an earlier one.
    pub(super) fn want_back_what_they_cut(&mut self, token: i64, batch: i64) -> Result<()> {
        let sql = format!(
            "WITH RECURSIVE down(id, undone) AS (
               VALUES (?1, 1)
               UNION ALL SELECT b.id, NOT undone FROM batch b JOIN down ON b.undone_by = down.id)
             UPDATE cut_link SET undo = ?2 WHERE deletion IN (
               SELECT seq FROM outbox JOIN down ON batch = down.id
               WHERE undone AND {IS_DELETION}
                 AND (state IN (1, 2, 5) OR is_doubtful AND sent_upto IS NOT NULL))
             RETURNING link"
        );
        self.work.links_back.extend(column::<i64>(self.conn, &sql, [token, batch])?);
        Ok(())
    }

    /// The user takes back bringing a task back, and Wrike had not heard of it yet. So the task stays
    /// deleted, and if somebody else restores it, nobody asked for its links. Unless the user has
    /// brought back the other task of a link and not taken that back: that one still waits.
    pub(super) fn want_no_links_back(&mut self, batch: i64) -> Result<()> {
        // Links that were about to be made are put away first, as long as it is known what they are.
        self.settle_links_back()?;
        let sql = "UPDATE cut_link SET undo = (
                     SELECT max(o.batch) FROM link_base l JOIN outbox o
                       ON o.entity_kind = 0 AND o.entity IN (l.predecessor, l.successor)
                     WHERE l.lid = link AND o.seq > deletion AND o.state NOT IN (8, 9)
                       AND o.edit ->> '$.RestoreTask' IS NOT NULL
                       AND o.entity != (SELECT entity FROM outbox WHERE seq = deletion)
                       AND 0 = (
                         WITH RECURSIVE up(id) AS (
                           SELECT undone_by FROM batch WHERE id = o.batch
                           UNION ALL SELECT b.undone_by FROM batch b JOIN up ON b.id = up.id)
                         SELECT count(id) % 2 FROM up))
                   WHERE undo = ?1 AND deletion IN (
                     SELECT d.seq FROM outbox r JOIN outbox d ON d.entity = r.entity
                     WHERE r.batch = ?1 AND r.state = 8 AND r.edit ->> '$.RestoreTask' IS NOT NULL
                       AND d.entity_kind = 0 AND d.edit ->> '$.DeleteTask' IS NOT NULL)";
        run(self.conn, sql, [batch]).map(|_| ())
    }

    /// This link is not to come back any more.
    pub(super) fn forget_cut(&self, entity: Entity) -> Result<()> {
        if let Entity::Link(link) = entity {
            run(self.conn, "DELETE FROM cut_link WHERE link = ?1", [link.0])?;
        }
        Ok(())
    }

    /// Wrike shows another version of a task that does not come from us. If the user has deleted that
    /// task, or is about to, somebody else had a hand in whether it is there.
    pub(crate) fn doubt_deletions(&self, task: i64, [old, new]: [i64; 2]) -> Result<()> {
        let sql =
            format!("SELECT 1 FROM outbox WHERE {IS_DELETION} AND entity = ?1 AND state IN (1, 2)");
        let is_doubtful = match (old, new) {
            (PRESENT, PRESENT) => exists(self.conn, &sql, [task])?,
            (IN_BIN, IN_BIN) | (IN_BIN | GONE, PRESENT) => true,
            _ => false,
        };
        if is_doubtful { self.doubt_links(task) } else { Ok(()) }
    }

    /// Somebody else had a hand in whether a task is there, or Wrike has brought its links back
    /// itself. If one of them is missing later, somebody may have removed it.
    pub(super) fn doubt_links(&self, task: i64) -> Result<()> {
        let sql = format!("UPDATE cut_link SET is_doubtful = 1 WHERE link IN {ITS_LINKS}");
        run(self.conn, &sql, [task]).map(|_| ())
    }

    /// Wrike has a link between two tasks. If that is one that was to come back, it is back.
    /// Otherwise the one that is about to be made finds it, or somebody has removed it before that.
    pub(crate) fn are_linked(&self, link: i64, ends: [i64; 2], is_own: bool) -> Result<()> {
        if is_own {
            let sql = "DELETE FROM cut_link WHERE undo IS NOT NULL AND link = ?1";
            run(self.conn, sql, [link])?;
        }
        let sql = "UPDATE cut_link SET is_doubtful = 1 WHERE link != ?3 AND link IN (
                     SELECT lid FROM link_base WHERE (predecessor, successor) = (?1, ?2)
                     UNION SELECT lid FROM link_base WHERE (predecessor, successor) = (?2, ?1))";
        run(self.conn, sql, [ends[0], ends[1], link]).map(|_| ())
    }

    /// Makes the links again whose tasks are both there since this write, and takes back what was
    /// not sent yet if one of them no longer is. Then the link waits for the task once more.
    pub(crate) fn settle_links_back(&mut self) -> Result<()> {
        self.settle()?;
        let is_new = |(old, new): &(Option<_>, Option<_>)| old.is_some() != new.is_some();
        let pairs = self.work.task_pairs.iter().filter(|(_, pair)| is_new(pair));
        let changed: Vec<i64> = pairs.map(|(task, _)| *task).collect();
        let due = std::mem::take(&mut self.work.links_back);
        if changed.is_empty() && due.is_empty() {
            return Ok(());
        }
        for (link, batch) in waiting(self.conn)? {
            let ends = [link.predecessor, link.successor];
            if !due.contains(&link.id.0) && !ends.iter().any(|end| changed.contains(&end.0)) {
                continue;
            }
            let entity = Entity::Link(link.id);
            match (self.own_create(entity)?, both_there(self.conn, &link)?) {
                (Some(edit), false) if edit.returns != Returns::No && edit.state.is_unsent() => {
                    self.put_away(&edit)?;
                }
                // It is about to be made, or the user has removed it before that.
                (Some(_), _) | (None, false) => {}
                (None, true) if self.is_wanted(&link)? => self.make_link_again(&link, batch)?,
                (None, true) => self.forget_cut(entity)?,
            }
            self.settle()?;
        }
        Ok(())
    }

    /// Whether a link is still to come back now that both of its tasks are there.
    fn is_wanted(&self, link: &Link) -> Result<bool> {
        let entity = Entity::Link(link.id);
        let made = entries(self.conn, "WHERE o.entity_kind = ?1 AND o.entity = ?2", entity.code())?;
        let by_user = made.iter().rfind(|e| e.creates() && e.returns == Returns::No);
        if let Some(made) = by_user
            && !self.in_force(made)?
            && self.was_undone_since_cut(made)?
        {
            // The user took that back while the task was away.
            return Ok(false);
        }
        let linked = "SELECT 1 FROM link WHERE lid != ?3
                        AND ((predecessor, successor) = (?1, ?2)
                          OR (predecessor, successor) = (?2, ?1))";
        Ok(!exists(self.conn, linked, [link.predecessor.0, link.successor.0, link.id.0])?)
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

    fn make_link_again(&mut self, link: &Link, batch: i64) -> Result<()> {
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
        let sql = "SELECT created FROM batch WHERE id = ?1";
        let created = record::value::<i64>(self.conn, sql, [batch])?.unwrap_or(0);
        let now = Timestamp::from_second(created).unwrap_or(Timestamp::UNIX_EPOCH);
        let new = self.write_entry(&edit, &subject, batch, now, None)?;
        let sql = "UPDATE outbox SET returns = ?2 WHERE seq = ?1";
        run(self.conn, sql, [new.id.0, Returns::Yes.code()])?;
        self.combine(&new)?;
        self.touch(&new)
    }

    /// Gives up links that were to come back, without a question. If that is because a task is not
    /// there, they still come back with that one. `is_replaced` says that something else has taken
    /// their place, or that they were never cut, so that they never do.
    pub fn drop_links(&mut self, edits: &[EditId], is_replaced: bool) -> Result<()> {
        self.step(|tx| {
            for id in edits {
                let live = [IntentState::Queued, IntentState::Uncertain];
                let entry = tx.expect(*id, &live, IntentState::Discarded)?;
                if is_replaced {
                    tx.forget_cut(entry.entity)?;
                }
                tx.put_away(&entry)?;
            }
            Ok(())
        })
    }

    /// Takes back making a link again. It keeps what the user has changed about it since.
    fn put_away(&mut self, edit: &Entry) -> Result<()> {
        if let Edit::AddLink { kind, lag, .. } = folded(self.conn, edit)? {
            let sql = "UPDATE link_base SET kind = ?2, lag = ?3 WHERE lid = ?1 AND state != 1";
            run(self.conn, sql, [edit.entity.code().1, link_kind_code(kind), lag])?;
        }
        self.discard(edit)?;
        self.discard_new(edit.entity)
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

    /// Forgets what is no longer needed: `before` is as in [`Tx::prune_history`]. A link that waits
    /// for a task which was erased since will never come back, and one that the user has removed instead
    /// need not.
    pub(super) fn prune_links(&self, before: Timestamp) -> Result<()> {
        run(
            self.conn,
            "DELETE FROM cut_link WHERE undo IN (SELECT id FROM batch WHERE created < ?1)
               AND EXISTS (
                 SELECT 1 FROM link_base l WHERE l.lid = cut_link.link AND (
                   EXISTS (SELECT 1 FROM task_base t
                           WHERE t.lid IN (l.predecessor, l.successor) AND t.state = 3)
                   OR 2 = (SELECT count(*) FROM task t WHERE t.lid IN (l.predecessor, l.successor))
                     AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.entity_kind = 1
                                     AND o.entity = l.lid AND o.state <= 4)))",
            [before.as_second()],
        )?;
        run(
            self.conn,
            "DELETE FROM link_base WHERE state = 3 AND refetch = 0
               AND lid NOT IN (SELECT link FROM cut_link)
               AND NOT EXISTS (SELECT 1 FROM outbox WHERE entity_kind = 1 AND entity = lid)",
            [],
        )?;
        let sql =
            "DELETE FROM subtask WHERE child IN (SELECT lid FROM task_base WHERE json IS NULL)";
        run(self.conn, sql, []).map(|_| ())
    }

    /// For [`crate::Store::verify`]: what is wrong with the tables of this file.
    pub(crate) fn check_links_back(&self) -> Result<Vec<String>> {
        let mut wrong = Vec::new();
        for (link, _) in waiting(self.conn)? {
            if both_there(self.conn, &link)? && self.own_create(Entity::Link(link.id))?.is_none() {
                wrong.push(format!("both tasks are there, but nothing makes {link:?} again"));
            }
        }
        let sql = "SELECT 'cut_link refers to no ' || \"parent\" FROM pragma_foreign_key_check('cut_link')
                   UNION ALL SELECT 'the parent tasks of ' || t.lid || ' are wrong' FROM task_base t
                   WHERE t.state = 1 AND (
                     SELECT json_group_array(DISTINCT told.value ORDER BY told.value)
                     FROM json_each(t.json, '$.superTaskIds') told WHERE told.value IS NOT NULL
                   ) != (SELECT json_group_array(parent ORDER BY parent) FROM subtask
                         WHERE child = t.lid)";
        wrong.extend(column::<String>(self.conn, sql, [])?);
        Ok(wrong)
    }
}

/// The links that wait to be made again, and the action that wants each of them. Those that were cut
/// last are first. Of two between the same tasks, it is the one that was there: the last one that was
/// certainly cut. The other one can be on the list of the same deletion, or of a later one, if nobody
/// knew yet that it was gone.
fn waiting(conn: &Connection) -> Result<Vec<(Link, i64)>> {
    let sql = "SELECT l.lid, l.predecessor, l.successor, l.kind, l.lag, max(c.undo)
               FROM cut_link c JOIN link_base l ON l.lid = c.link
               WHERE c.undo IS NOT NULL GROUP BY l.lid
               WINDOW pair AS (
                 PARTITION BY min(l.predecessor, l.successor), max(l.predecessor, l.successor))
               ORDER BY max(max(c.deletion)) OVER pair DESC, min(l.lid) OVER pair,
                 max(iif(c.is_doubtful, 0, c.deletion)) DESC, max(c.deletion) DESC";
    collect(conn, sql, [], |row| Ok((record::read_link(row)?, row.get(5)?)))
}

fn both_there(conn: &Connection, link: &Link) -> Result<bool> {
    let sql = "SELECT 1 WHERE 2 = (SELECT count(*) FROM task WHERE lid IN (?1, ?2))";
    exists(conn, sql, [link.predecessor.0, link.successor.0])
}
