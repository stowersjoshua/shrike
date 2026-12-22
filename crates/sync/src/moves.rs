//! Dates that Wrike changes by itself.
//!
//! When a task moves, Wrike moves the tasks that wait for it. So the order of edits decides which
//! tasks move: a link that the user took away before moving a task must be gone in Wrike before
//! the task moves there, and a link that they added afterward must not be there yet. Every edit
//! that can move something, or that changes what moves, waits for the earlier ones on its chain.
//!
//! If the user changed one of the tasks that Wrike moves too, the new dates in Wrike are the
//! user's own doing and no conflict. So the engine notes the dates before it sends such an edit,
//! reads them again afterward, and holds back other changes of the same dates in between.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use api::Id;
use model::{Edit, EditId, LinkId, TaskId};
use store::{Entity, Intent, IntentState, Slot, Store, StoreError, Value, View};

use crate::family::Family;
use crate::job::{Found, Subject};
use crate::line::Line;
use crate::marks::Move;
use crate::same::{same_schedule, same_value};
use crate::{Engine, Result};

/// If more links than this changed at once, everything is asked for again.
const MANY: usize = 200;

/// Which tasks wait for which in Wrike, as far as it was needed.
#[derive(Debug, Default)]
pub(crate) struct Chains {
    after: BTreeMap<TaskId, Vec<TaskId>>,
    before: BTreeMap<TaskId, Vec<TaskId>>,
    /// Tasks that go with one that is deleted.
    families: BTreeMap<EditId, Vec<TaskId>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    After,
    Before,
}

/// What an edit has to do with dates.
struct Reach {
    /// The tasks whose dates or links it changes.
    own: Vec<TaskId>,
    /// Those of them that move the tasks after them.
    from: Vec<TaskId>,
}

impl Chains {
    /// Forgets what Wrike has told anew. Returns whether it did.
    pub fn refresh(&mut self, store: &mut Store) -> Result<bool> {
        let changed = store.changed_links();
        if changed.is_empty() {
            return Ok(false);
        }
        if changed.len() > MANY {
            self.after.clear();
            self.before.clear();
            return Ok(true);
        }
        let view = store.view();
        for link in changed {
            if let Some((first, second)) = view.link_ends(link)? {
                self.after.remove(&first);
                self.before.remove(&second);
            }
        }
        Ok(true)
    }

    /// Forgets about edits that are settled.
    pub fn tidy(&mut self, line: &Line) {
        self.families.retain(|edit, _| line.contains(*edit));
    }

    /// The tasks right after or before one. With a line, also because of links that are still to
    /// be made.
    fn next_to(
        &mut self,
        view: &View<'_>,
        line: Option<&Line>,
        task: TaskId,
        way: Way,
    ) -> Result<Vec<TaskId>> {
        let known = if way == Way::After { &mut self.after } else { &mut self.before };
        let mut found = match known.get(&task) {
            Some(found) => found.clone(),
            None => {
                let found = match way {
                    Way::After => view.successors(task)?,
                    Way::Before => view.predecessors(task)?,
                };
                known.insert(task, found.clone());
                found
            }
        };
        for intent in line.into_iter().flat_map(|line| line.naming(Entity::Task(task))) {
            if let Edit::AddLink { predecessor, successor, .. } = intent.edit {
                match way {
                    Way::After if predecessor == task => found.push(successor),
                    Way::Before if successor == task => found.push(predecessor),
                    _ => {}
                }
            }
        }
        Ok(found)
    }

    /// Adds everything after or before some tasks. What is already in the set was followed to
    /// the end before.
    fn follow(
        &mut self,
        view: &View<'_>,
        line: Option<&Line>,
        from: &[TaskId],
        way: Way,
        all: &mut HashSet<TaskId>,
    ) -> Result<()> {
        let mut open = from.to_vec();
        while let Some(task) = open.pop() {
            let next = self.next_to(view, line, task, way)?;
            open.extend(next.into_iter().filter(|task| all.insert(*task)));
        }
        Ok(())
    }

    fn reach(
        &mut self,
        view: &View<'_>,
        line: &Line,
        family: &Family,
        intent: &Intent,
    ) -> Result<Option<Reach>> {
        let ends = |link: LinkId| -> Result<Vec<TaskId>> {
            if let Some((first, second)) = view.link_ends(link)? {
                return Ok(vec![first, second]);
            }
            let maker = line.maker(Entity::Link(link));
            Ok(match maker.map(|maker| &maker.edit) {
                Some(Edit::AddLink { predecessor, successor, .. }) => {
                    vec![*predecessor, *successor]
                }
                _ => Vec::new(),
            })
        };
        Ok(Some(match &intent.edit {
            Edit::SetSchedule(task, _) => Reach { own: vec![*task], from: vec![*task] },
            Edit::AddLink { predecessor, successor, .. } => {
                Reach { own: vec![*predecessor, *successor], from: vec![*successor] }
            }
            Edit::ChangeLink { link, .. } => {
                let own = ends(*link)?;
                Reach { from: own.last().copied().into_iter().collect(), own }
            }
            // Without the link, neither task moves the other. Nothing moves because of that.
            Edit::RemoveLink(link) => Reach { own: ends(*link)?, from: Vec::new() },
            // Its links go with it, and those of its subtasks.
            Edit::DeleteTask(task) => {
                let own = match self.families.entry(intent.id) {
                    Entry::Occupied(known) => known.get().clone(),
                    Entry::Vacant(new) => {
                        new.insert(with_subtasks(view, line, family, *task)?).clone()
                    }
                };
                Reach { own, from: Vec::new() }
            }
            _ => return Ok(None),
        }))
    }

    /// The note to keep while an edit is on its way, if it can move anything.
    pub fn note(
        &mut self,
        view: &View<'_>,
        line: &Line,
        family: &Family,
        intent: &Intent,
    ) -> Result<Option<Move>> {
        let Some(Reach { from, .. }) = self.reach(view, line, family, intent)? else {
            return Ok(None);
        };
        let mut moved = HashSet::new();
        // Links that are still to be made move nothing yet.
        self.follow(view, None, &from, Way::After, &mut moved)?;
        match intent.edit {
            Edit::SetSchedule(task, _) => _ = moved.remove(&task),
            _ => moved.extend(from),
        }
        let mut before = Vec::new();
        for task in moved.into_iter().collect::<BTreeSet<_>>() {
            before.extend(view.server_task(task)?.map(|known| (task, known.schedule)));
        }
        Ok(Some(Move { by: intent.id, before }).filter(|note| !note.before.is_empty()))
    }
}

/// A task and all that hang below it, as far as Wrike has told.
fn with_subtasks(
    view: &View<'_>,
    line: &Line,
    family: &Family,
    task: TaskId,
) -> Result<Vec<TaskId>> {
    let mut found = vec![task];
    let mut seen: BTreeSet<Id> = BTreeSet::new();
    let mut open: Vec<Id> = line.remote(view, Entity::Task(task))?.into_iter().collect();
    while let Some(remote) = open.pop() {
        for below in family.subtasks(&remote) {
            if seen.insert(below.clone()) {
                found.extend(view.task_by_remote(&below)?);
                open.push(below);
            }
        }
    }
    Ok(found)
}

/// What the edits before one can still move.
#[derive(Debug, Default)]
pub(crate) struct Earlier {
    own: HashSet<TaskId>,
    /// Everything after a task that an edit moves.
    after: HashSet<TaskId>,
    /// Everything before a task that an edit changes.
    before: HashSet<TaskId>,
}

impl Earlier {
    /// Whether an edit has to wait for one that was passed here before. Call it for every edit
    /// that Wrike does not have and that is not up to the user, oldest first.
    ///
    /// An edit only ever waits for older ones, so two never wait for each other. The oldest one
    /// is sent, or something is wrong with it and the user is asked. Either way it no longer
    /// holds up the others.
    pub fn hold(
        &mut self,
        chains: &mut Chains,
        view: &View<'_>,
        line: &Line,
        family: &Family,
        intent: &Intent,
    ) -> Result<bool> {
        let Some(Reach { own, from }) = chains.reach(view, line, family, intent)? else {
            return Ok(false);
        };
        let holds = own.iter().any(|task| self.own.contains(task) || self.after.contains(task))
            || from.iter().any(|task| self.before.contains(task));
        chains.follow(view, Some(line), &from, Way::After, &mut self.after)?;
        chains.follow(view, Some(line), &own, Way::Before, &mut self.before)?;
        self.own.extend(own);
        Ok(holds)
    }
}

impl Engine {
    /// Asks for the tasks that may have moved, and closes the notes for which all is known.
    pub(crate) fn follow_moves(&mut self, store: &Store) -> Result<()> {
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
                        // One that cannot be read must not hold up the others.
                        let remote = self.push.line.remote(&view, Entity::Task(*task))?;
                        let is_readable = !self.reads.suspects.contains_key(task)
                            && !remote.is_some_and(|id| self.reads.is_bad(&id));
                        if self.push.look(subject, since).is_none() && is_readable {
                            self.push.need(subject, since);
                            is_known = false;
                        }
                    }
                    if is_known {
                        self.close_move(&view, &note)?;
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

    fn close_move(&mut self, view: &View<'_>, note: &Move) -> Result<()> {
        for (task, before) in &note.before {
            if matches!(self.push.look(Subject::Task(*task), 0), Some(Found::Gone)) {
                continue;
            }
            let Some(after) = view.server_task(*task)?.map(|task| task.schedule) else { continue };
            if same_schedule(before, &after) {
                continue;
            }
            for intent in self.push.line.naming(Entity::Task(*task)) {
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
