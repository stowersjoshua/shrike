//! The order in which the dates of linked tasks are sent.
//!
//! When a task moves, Wrike moves the tasks that wait for it by the same time. If the user gave
//! several of them new dates in one action, the first one of a chain has to arrive first. Otherwise
//! Wrike moves a later one away from where the user has just put it.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use jiff::Timestamp;
use model::{Edit, EditId, TaskId};
use rusqlite::Connection;

use super::Trouble;
use crate::error::{Result, StoreError};
use crate::intent::{Entry, IntentState, entries, entry};
use crate::record::{column, run, value};
use crate::tree::goes_along;
use crate::tx::Tx;

fn moved(edit: &Edit) -> Option<TaskId> {
    match edit {
        Edit::SetSchedule(task, _) => Some(*task),
        _ => None,
    }
}

/// Puts what moves tasks in the order of the tasks. Everything else stays in its place, and so do
/// several moves of one task among each other.
fn rearrange<T: Clone>(items: &mut [T], order: &[TaskId], task: impl Fn(&T) -> Option<TaskId>) {
    let rank: HashMap<TaskId, usize> = order.iter().zip(0..).map(|(id, at)| (*id, at)).collect();
    let places: Vec<usize> = (0..items.len()).filter(|at| task(&items[*at]).is_some()).collect();
    let mut moves: Vec<T> = places.iter().map(|at| items[*at].clone()).collect();
    moves.sort_by_key(|item| task(item).and_then(|id| rank.get(&id).copied()));
    for (at, item) in places.into_iter().zip(moves) {
        items[at] = item;
    }
}

/// The edit that was made last.
fn newest(conn: &Connection) -> Result<EditId> {
    let last: Option<i64> = value(conn, "SELECT max(seq) FROM outbox", [])?;
    last.map(EditId).ok_or(StoreError::NotFound)
}

impl Tx<'_> {
    /// The edits of one action, with the moves in an order that Wrike does not undo.
    pub(super) fn in_link_order(&self, edits: &[Edit]) -> Result<Vec<Edit>> {
        let mut sorted = edits.to_vec();
        // Whether a task is there matters to the edits around it, so those stay as they are.
        let exists = |edit: &Edit| matches!(edit, Edit::DeleteTask(_) | Edit::RestoreTask(_));
        if edits.iter().any(exists) {
            if edits.iter().all(|edit| matches!(edit, Edit::DeleteTask(_))) {
                self.subtasks_first(&mut sorted)?;
            }
            return Ok(sorted);
        }
        let new_links: Vec<(TaskId, TaskId)> = edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::AddLink { predecessor, successor, .. } => Some((*predecessor, *successor)),
                _ => None,
            })
            .collect();
        let tasks: Vec<TaskId> = edits.iter().filter_map(moved).collect();
        rearrange(&mut sorted, &self.first_ones_first(&tasks, &new_links)?, moved);
        Ok(sorted)
    }

    /// Wrike never confirms what goes along with a deleted task, and then nobody knows for certain what
    /// has cut its links. So what is deleted together with its parent task is deleted before it.
    fn subtasks_first(&self, deletions: &mut [Edit]) -> Result<()> {
        let tasks: Vec<TaskId> = deletions.iter().filter_map(Edit::task).collect();
        let mut depth: HashMap<TaskId, usize> = tasks.iter().map(|task| (*task, 0)).collect();
        for task in &tasks {
            for below in goes_along(self.conn, *task)?.iter().skip(1) {
                depth.entry(*below).and_modify(|above| *above += 1);
            }
        }
        deletions.sort_by_key(|edit| Reverse(edit.task().and_then(|t| depth.get(&t).copied())));
        Ok(())
    }

    /// The same for edits that are taken back or made again.
    pub(super) fn entries_in_link_order(&self, edits: &mut [Entry]) -> Result<()> {
        let exists = |e: &Entry| matches!(e.edit, Edit::DeleteTask(_) | Edit::RestoreTask(_));
        if edits.iter().any(exists) {
            return Ok(());
        }
        let task = |entry: &Entry| moved(&entry.edit);
        let tasks: Vec<TaskId> = edits.iter().filter_map(task).collect();
        rearrange(edits, &self.first_ones_first(&tasks, &[])?, task);
        Ok(())
    }

    /// These tasks, each once, every one after those that it waits for. Also if there are others
    /// in between. Tasks that have nothing to do with each other stay in the given order.
    fn first_ones_first(
        &self,
        tasks: &[TaskId],
        new_links: &[(TaskId, TaskId)],
    ) -> Result<Vec<TaskId>> {
        let mut place: HashMap<TaskId, usize> = HashMap::new();
        for (at, task) in tasks.iter().enumerate() {
            place.entry(*task).or_insert(at);
        }
        let mut order: Vec<TaskId> = tasks.to_vec();
        order.retain({
            let mut at = 0..;
            move |task| at.next() == place.get(task).copied()
        });
        if order.len() < 2 {
            return Ok(order);
        }
        let place: HashMap<TaskId, usize> = order.iter().copied().zip(0..).collect();
        let mut after: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
        let mut waits_for: HashMap<TaskId, usize> = HashMap::new();
        let mut open = order.clone();
        while let Some(task) = open.pop() {
            if after.contains_key(&task) {
                continue;
            }
            // As the user sees them, and those that are only about to go in Wrike.
            let sql = "SELECT successor FROM link WHERE predecessor = ?1
                       UNION SELECT successor FROM link_base
                       WHERE predecessor = ?1 AND state = 1 AND successor IS NOT NULL";
            let found = column::<i64>(self.conn, sql, [task.0])?.into_iter().map(TaskId);
            let new = new_links.iter().filter(|(first, _)| *first == task).map(|(_, next)| *next);
            let mut next: Vec<TaskId> = found.chain(new).collect();
            next.sort_unstable();
            next.dedup();
            for id in &next {
                *waits_for.entry(*id).or_default() += 1;
            }
            open.extend(&next);
            after.insert(task, next);
        }
        // Those in between have no place of their own and must not hold up anybody.
        let turn = |task: TaskId| Reverse((place.get(&task).copied(), task));
        let is_free = |task: &&TaskId| !waits_for.contains_key(task);
        let mut ready: BinaryHeap<_> = after.keys().filter(is_free).map(|id| turn(*id)).collect();
        let mut sorted = Vec::with_capacity(order.len());
        while let Some(Reverse((place, task))) = ready.pop() {
            if place.is_some() {
                sorted.push(task);
            }
            for next in after.get(&task).into_iter().flatten() {
                if let Some(count) = waits_for.get_mut(next) {
                    *count -= 1;
                    if *count == 0 {
                        ready.push(turn(*next));
                    }
                }
            }
        }
        // Wrike allows no circles, but if there is one, nobody may get lost in it.
        order.retain(|task| !sorted.contains(task));
        sorted.extend(order);
        Ok(sorted)
    }

    /// Makes some moves of the user again, because Wrike moved the tasks away since. They belong
    /// to the same action as before, so undoing it goes back to where it began.
    pub fn move_again(&mut self, edits: &[EditId], now: Timestamp) -> Result<Vec<EditId>> {
        self.step(|tx| {
            let mut again = Vec::new();
            for id in edits {
                again.push(entry(tx.conn, *id)?);
            }
            tx.entries_in_link_order(&mut again)?;
            let mut made = Vec::new();
            for old in again {
                match tx.push(&old.edit, old.batch, now, None, None) {
                    Ok(_) => {
                        let new = newest(tx.conn)?;
                        let sql = "UPDATE outbox SET (insisted, insisted_no) =
                                     (SELECT insisted, insisted_no FROM outbox WHERE seq = ?2)
                                   WHERE seq = ?1";
                        run(tx.conn, sql, [new.0, old.id.0])?;
                        made.push(new);
                    }
                    Err(StoreError::NotFound) => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(made)
        })
    }

    /// The same, but it is not certain that it was Wrike who moved the tasks away. So the user
    /// has to decide.
    pub fn ask_again(&mut self, edits: &[EditId], now: Timestamp) -> Result<()> {
        self.step(|tx| {
            let mut waits = Vec::new();
            for id in tx.move_again(edits, now)? {
                if entry(tx.conn, id)?.state == IntentState::Queued {
                    waits.push(id);
                }
            }
            tx.set_aside(&waits, &Trouble::Conflict)
        })
    }

    /// The other half of a move from one folder or parent task to another. Taking a task out of
    /// the old place without putting it into the new one would leave it nowhere.
    pub(super) fn other_half(&self, of: &Entry) -> Result<Vec<Entry>> {
        let is_home = |edit: &Edit| {
            matches!(
                edit,
                Edit::AddFolder(..)
                    | Edit::RemoveFolder(..)
                    | Edit::AddParent(..)
                    | Edit::RemoveParent(..)
            )
        };
        if !is_home(&of.edit) {
            return Ok(Vec::new());
        }
        let (kind, lid) = of.entity.code();
        let mut found = entries(
            self.conn,
            "WHERE o.batch = ?1 AND o.entity_kind = ?2 AND o.entity = ?3",
            [of.batch, kind, lid],
        )?;
        found.retain(|other| {
            other.id != of.id && is_home(&other.edit) && other.state.needs_attention()
        });
        Ok(found)
    }

    /// The unsent edits that take a task out of its old folder because it goes into the one that
    /// `entry` names. With `by` also those that this edit took over.
    pub(super) fn leaving_for(&self, entry: &Entry, by: Option<EditId>) -> Result<Vec<Entry>> {
        if !matches!(entry.edit, Edit::AddFolder(..)) {
            return Ok(Vec::new());
        }
        let (kind, lid) = entry.entity.code();
        let mut found = entries(
            self.conn,
            "WHERE o.batch = ?1 AND o.entity_kind = ?2 AND o.entity = ?3",
            [entry.batch, kind, lid],
        )?;
        found.retain(|other| {
            let taken = by.is_some() && other.replaced_by == by;
            matches!(other.edit, Edit::RemoveFolder(..) | Edit::RemoveParent(..))
                && (taken || other.state.is_unsent())
        });
        Ok(found)
    }
}
