//! Dates that Wrike changes by itself.
//!
//! When a task moves, Wrike moves the tasks that wait for it. If the user changed one of those
//! too, the new dates in Wrike are the user's own doing and no conflict. So the engine notes the
//! dates before it sends such an edit, reads them again afterward, and holds back other changes
//! of the same dates in between.

use std::collections::{BTreeMap, BTreeSet};

use model::{Edit, EditId, LinkId, Scope, TaskId};
use store::{Intent, IntentState, Slot, Store, StoreError, Value, View};

use crate::decide::is_stuck;
use crate::job::{Found, Subject};
use crate::marks::Move;
use crate::same::{same_schedule, same_value};
use crate::{Engine, Result};

/// Answers which dates may still move.
#[derive(Debug)]
pub(crate) struct Moves<'a> {
    pub open: &'a [Move],
    pub successors: &'a BTreeMap<LinkId, TaskId>,
    /// What each edit can move, worked out once.
    known: BTreeMap<EditId, BTreeSet<TaskId>>,
}

impl<'a> Moves<'a> {
    pub fn new(open: &'a [Move], successors: &'a BTreeMap<LinkId, TaskId>) -> Self {
        Self { open, successors, known: BTreeMap::new() }
    }

    /// Whether an earlier edit has to be finished before the dates of a task are changed.
    pub fn hold(
        &mut self,
        view: &View<'_>,
        all: &[Intent],
        intent: &Intent,
        task: TaskId,
    ) -> Result<bool> {
        let mut open = self.open.iter().filter(|open| open.by != intent.id);
        if open.any(|open| open.before.iter().any(|(moved, _)| *moved == task)) {
            return Ok(true);
        }
        for earlier in all.iter().take_while(|other| other.id < intent.id) {
            if !earlier.state.is_live() || !can_move(&earlier.edit) || is_stuck(all, earlier) {
                continue;
            }
            if !self.known.contains_key(&earlier.id) {
                self.known.insert(earlier.id, moved_by(view, self.successors, earlier)?);
            }
            if self.known.get(&earlier.id).is_some_and(|moved| moved.contains(&task)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn can_move(edit: &Edit) -> bool {
    matches!(edit, Edit::SetSchedule(..) | Edit::AddLink { .. } | Edit::ChangeLink { .. })
}

/// Every task whose dates Wrike may change because of an edit.
fn moved_by(
    view: &View<'_>,
    successors: &BTreeMap<LinkId, TaskId>,
    intent: &Intent,
) -> Result<BTreeSet<TaskId>> {
    let mut found = BTreeSet::new();
    let mut next = Vec::new();
    let own = match &intent.edit {
        Edit::SetSchedule(task, _) => {
            next.push(*task);
            Some(*task)
        }
        Edit::AddLink { successor, .. } => {
            found.insert(*successor);
            next.push(*successor);
            None
        }
        Edit::ChangeLink { link, .. } => {
            let end = successors.get(link).copied();
            found.extend(end);
            next.extend(end);
            None
        }
        _ => None,
    };
    while let Some(task) = next.pop() {
        for (link, _) in view.detail(task)?.into_iter().flat_map(|detail| detail.links) {
            if link.predecessor == task && found.insert(link.successor) {
                next.push(link.successor);
            }
        }
    }
    if let Some(own) = own {
        found.remove(&own);
    }
    Ok(found)
}

/// The note to keep while an edit is on its way, if it can move anything.
pub(crate) fn note(
    view: &View<'_>,
    successors: &BTreeMap<LinkId, TaskId>,
    intent: &Intent,
) -> Result<Option<Move>> {
    if !can_move(&intent.edit) {
        return Ok(None);
    }
    let mut before = Vec::new();
    for task in moved_by(view, successors, intent)? {
        before.extend(view.server_task(task)?.map(|known| (task, known.schedule)));
    }
    Ok(Some(Move { by: intent.id, before }).filter(|note| !note.before.is_empty()))
}

impl Engine {
    /// Finds the later task of every link that the user changed.
    pub(crate) fn note_successors(&mut self, store: &Store, all: &[Intent]) -> Result<()> {
        let mut wanted = BTreeSet::new();
        for intent in all.iter().filter(|intent| intent.state.is_live()) {
            if let Edit::ChangeLink { link, .. } = &intent.edit
                && !self.push.successors.contains_key(link)
            {
                wanted.insert(*link);
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let view = store.view();
        for space in &view.catalog()?.spaces {
            for link in view.tasks(Scope::Folder(*space))?.links {
                if wanted.contains(&link.id) {
                    self.push.successors.insert(link.id, link.successor);
                }
            }
        }
        Ok(())
    }

    /// Asks for the tasks that may have moved, and closes the notes for which all is known.
    pub(crate) fn follow_moves(&mut self, store: &Store, all: &[Intent]) -> Result<()> {
        let view = store.view();
        let mut open = Vec::new();
        for note in std::mem::take(&mut self.push.notes.moves) {
            let state = match view.intent(note.by) {
                Ok(intent) => intent.state,
                Err(StoreError::NotFound) => continue,
                Err(error) => return Err(error),
            };
            match state {
                IntentState::Sending | IntentState::Uncertain => open.push(note),
                IntentState::Acknowledged => {
                    let since = self.push.settled_at.get(&note.by).copied().unwrap_or(0);
                    let mut is_known = true;
                    for (task, _) in &note.before {
                        let subject = Subject::Task(*task);
                        let is_suspect = self.reads.suspects.contains_key(task);
                        if self.push.look(subject, since).is_none() && !is_suspect {
                            self.push.need(subject, since);
                            is_known = false;
                        }
                    }
                    if is_known {
                        self.close_move(&view, &note, all)?;
                    } else {
                        open.push(note);
                    }
                }
                // It did not happen.
                _ => {}
            }
        }
        self.push.notes.moves = open;
        Ok(())
    }

    fn close_move(&mut self, view: &View<'_>, note: &Move, all: &[Intent]) -> Result<()> {
        for (task, before) in &note.before {
            if matches!(self.push.look(Subject::Task(*task), 0), Some(Found::Gone)) {
                continue;
            }
            let Some(after) = view.server_task(*task)?.map(|task| task.schedule) else { continue };
            if same_schedule(before, &after) {
                continue;
            }
            for intent in all {
                let is_affected = intent.state.is_live()
                    && intent.slot == Slot::Schedule
                    && intent.edit.task() == Some(*task);
                let known = self.push.notes.moved.get(&intent.id);
                let was_right =
                    same_value(Slot::Schedule, &intent.expected, &Value::Schedule(*before))
                        || known.is_some_and(|known| same_schedule(known, before));
                if is_affected && was_right {
                    self.push.notes.moved.insert(intent.id, after);
                }
            }
        }
        Ok(())
    }
}
