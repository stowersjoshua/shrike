//! Where moved and new tasks go in the manual order.

use model::{Edit, NewTask, Side, StatusId, TaskId, replay};
use rusqlite::{Connection, params};

use crate::error::{Result, StoreError};
use crate::record::{exists, value};
use crate::tx::Tx;

impl Tx<'_> {
    /// What only Wrike can decide, guessed for display: the place of a moved or new task and the
    /// status of a new one.
    pub(super) fn provisional(&self, edit: &Edit) -> Result<(Option<String>, Option<StatusId>)> {
        match edit {
            Edit::MoveNextTo { task, anchor, side } => {
                let place = self.rank_beside(*anchor, *side, Some(*task))?;
                Ok((Some(place.ok_or(StoreError::NotFound)?), None))
            }
            Edit::CreateTask(NewTask { status, folder, parent, place, .. }) => {
                let beside = match place {
                    Some((anchor, side)) => self.rank_beside(*anchor, *side, None)?,
                    None => None,
                };
                let rank = match beside {
                    Some(rank) => rank,
                    None => {
                        let top = "SELECT rank FROM task ORDER BY rank DESC LIMIT 1";
                        let top: Option<String> = value(self.conn, top, [])?;
                        replay::rank_between(None, top.as_deref())
                    }
                };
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
                Ok((Some(rank), status))
            }
            _ => Ok((None, None)),
        }
    }

    /// A place directly above or below `anchor`, not counting `moved`. `None` if the anchor is
    /// not there.
    fn rank_beside(
        &self,
        anchor: TaskId,
        side: Side,
        moved: Option<TaskId>,
    ) -> Result<Option<String>> {
        let rank = "SELECT rank FROM task WHERE lid = ?1";
        let Some(rank) = value::<String>(self.conn, rank, [anchor.0])? else { return Ok(None) };
        let sql = match side {
            Side::Above => {
                "SELECT rank FROM task WHERE rank > ?1 AND lid IS NOT ?2 ORDER BY rank LIMIT 1"
            }
            Side::Below => {
                "SELECT rank FROM task WHERE rank < ?1 AND lid IS NOT ?2
                 ORDER BY rank DESC LIMIT 1"
            }
        };
        let other: Option<String> = value(self.conn, sql, params![rank, moved.map(|id| id.0)])?;
        Ok(Some(match side {
            Side::Above => replay::rank_between(other.as_deref(), Some(&rank)),
            Side::Below => replay::rank_between(Some(&rank), other.as_deref()),
        }))
    }

    /// A task directly below or above, and the side of it on which `task` is now.
    pub(super) fn neighbor(&self, task: TaskId, rank: &str) -> Result<Option<(TaskId, Side)>> {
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
}

/// Takes the place out of a new task if Wrike does not have the task next to it, because it would
/// refuse the whole request.
pub(crate) fn drop_unknown_place(conn: &Connection, edit: &mut Edit) -> Result<()> {
    let Edit::CreateTask(new) = edit else { return Ok(()) };
    let Some((anchor, _)) = new.place else { return Ok(()) };
    let there = "SELECT 1 FROM task_base WHERE lid = ?1 AND state = 1 AND remote_id IS NOT NULL";
    if !exists(conn, there, [anchor.0])? {
        new.place = None;
    }
    Ok(())
}
