//! Tasks that we can no longer see, or no longer want.

use jiff::{SignedDuration, Timestamp};
use model::TaskId;
use rusqlite::params;

use crate::apply::RequestNo;
use crate::error::{Result, StoreError};
use crate::project::GONE;
use crate::record::{exists, run, value};
use crate::tx::Tx;

/// How long a task must stay unreadable before it is removed.
const SECOND_LOOK: SignedDuration = SignedDuration::from_mins(10);

impl Tx<'_> {
    /// Wrike answered 403 or 404 for a task that was asked for alone. The first time this is only
    /// noted. If it happens again at least ten minutes later, the task is removed; returns true.
    /// A task with unsettled edits is hidden, but its content is kept for the user's decision.
    ///
    /// If the first time lies ahead of `now`, the clock was wrong then, and the ten minutes start
    /// again.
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
                Some(since) if since <= now.as_second() => Ok(false),
                _ => {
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
}
