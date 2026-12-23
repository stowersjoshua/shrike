//! Taking in approvals. They are only shown, so they are kept as Wrike tells them.

use api::wire;
use model::TaskId;
use rusqlite::{Connection, params};

use crate::error::Result;
use crate::record::{collect, column, run, value};
use crate::tx::Tx;
use crate::view;
use crate::wire as convert;

impl Tx<'_> {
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

    pub(crate) fn mark_loaded(&mut self, task: TaskId, bit: i64) -> Result<()> {
        self.with_other_state(task, |tx| {
            run(
                tx.conn,
                "UPDATE task_base SET loaded = loaded | ?2 WHERE lid = ?1",
                [task.0, bit],
            )?;
            Ok(())
        })
    }

    /// While a task was away, its comments could not be read, and new ones were not told.
    pub(crate) fn mark_returned(&mut self, task: TaskId) -> Result<()> {
        self.with_other_state(task, |tx| {
            run(tx.conn, "UPDATE task_base SET loaded = loaded & ~1 WHERE lid = ?1", [task.0])?;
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
