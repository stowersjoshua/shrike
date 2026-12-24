//! Dates that Wrike changes by itself.
//!
//! When a task moves, Wrike moves the tasks that wait for it. So the order of edits decides which
//! tasks move: a link that the user took away before moving a task must be gone in Wrike before
//! the task moves there, and a link that they added afterward must not be there yet. Every edit
//! that can move something, or that changes what moves, waits for the earlier ones on its chain.
//!
//! If the user changed one of the tasks that Wrike moves too, the new dates in Wrike are the
//! user's own doing and no conflict. So the engine reads and notes the dates before it sends such
//! an edit, reads them again afterward, and holds back other changes of the same dates in between.
//! If that took so long that somebody else can have changed them, they count as somebody else's.
//!
//! And if the user had given such a task its dates in the same action or later, Wrike has just
//! moved it away from where the user wants it. Then those dates are sent again.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};

use api::Id;
use jiff::Timestamp;
use model::{Edit, EditId, LinkId, Schedule, TaskId};
use store::{Entity, Intent, IntentState, Slot, Store, StoreError, Value, View};

use crate::decide::FRESH;
use crate::family::Family;
use crate::job::{Found, Subject};
use crate::line::Line;
use crate::marks::Move;
use crate::same::{is_shifted, same_schedule, same_value};
use crate::watch::{LATE, Rest};
use crate::{Engine, Ms, Result, SECOND};

/// If more links than this changed at once, everything is asked for again.
const MANY: usize = 200;
/// If Wrike does not say when, dates that were read this soon after an edit left were moved by it.
const AT_ONCE: Ms = 15 * SECOND;
/// If the tasks after a moved one are still where they were, they are looked at again after this
/// time.
const SLOW: Ms = 3 * SECOND;
/// Wrike moves other tasks within this many seconds of the one that the user has moved. Whoever
/// changes them later was somebody else, or Wrike took its time, and then the user is asked.
pub(crate) const TOGETHER: i64 = 2;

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

/// Whether Wrike can move other tasks because of an edit.
pub(crate) fn can_move_others(edit: &Edit) -> bool {
    matches!(edit, Edit::SetSchedule(..) | Edit::AddLink { .. } | Edit::ChangeLink { .. })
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

    /// Those of some tasks that are after none of the others.
    pub fn first_of(&mut self, view: &View<'_>, tasks: &[TaskId]) -> Result<BTreeSet<TaskId>> {
        let after = self.after_all(view, tasks)?;
        Ok(tasks.iter().filter(|task| !after.contains(task)).copied().collect())
    }

    /// Everything after some tasks, as Wrike has the links.
    pub fn after_all(&mut self, view: &View<'_>, tasks: &[TaskId]) -> Result<HashSet<TaskId>> {
        let mut after = HashSet::new();
        self.follow(view, None, tasks, Way::After, &mut after)?;
        Ok(after)
    }

    /// The tasks that Wrike can move because of an edit.
    pub fn followers(
        &mut self,
        view: &View<'_>,
        line: &Line,
        family: &Family,
        intent: &Intent,
    ) -> Result<BTreeSet<TaskId>> {
        let Some(Reach { from, .. }) = self.reach(view, line, family, intent)? else {
            return Ok(BTreeSet::new());
        };
        let mut moved = HashSet::new();
        // Links that are still to be made move nothing yet.
        self.follow(view, None, &from, Way::After, &mut moved)?;
        match intent.edit {
            Edit::SetSchedule(task, _) => _ = moved.remove(&task),
            _ => moved.extend(from),
        }
        Ok(moved.into_iter().collect())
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

/// The dates that the user saw when deleting a task, if they are others now.
fn seen_dates(view: &View<'_>, deletion: EditId) -> Result<Option<Value>> {
    let changes = view.changes_since_seen(deletion)?.unwrap_or_default();
    let dates = changes.into_iter().find(|(slot, _, _)| *slot == Slot::Schedule);
    Ok(dates.map(|(_, then, _)| then))
}

impl Engine {
    /// Asks for the tasks that may have moved, and closes the notes for which all is known.
    pub(crate) fn follow_moves(&mut self, store: &mut Store) -> Result<()> {
        let view = store.view();
        self.push.slow_at = None;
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
                        if self.push.look(subject, since).is_none()
                            && self.is_readable(&view, *task)?
                        {
                            self.push.need(subject, since);
                            is_known = false;
                        }
                    }
                    if is_known && self.may_be_slow(&view, &note, since + SLOW)? {
                        is_known = false;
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
        self.check_watched(store)
    }

    /// Whether Wrike has not moved the tasks after a moved one yet. It does so at once as a rule. If
    /// not, the next edits must not build on dates that are about to change, so all is looked at
    /// once more, at this time or later.
    fn may_be_slow(&mut self, view: &View<'_>, note: &Move, at: Ms) -> Result<bool> {
        if !matches!(view.intent(note.by)?.edit, Edit::SetSchedule(..)) {
            return Ok(false);
        }
        let mut is_slow = false;
        for (task, _) in &note.before {
            let subject = Subject::Task(*task);
            let has_moved = view.changed_at(*task)? != note.updated.get(task).copied();
            if has_moved
                || self.push.look(subject, at).is_some()
                || matches!(self.push.look(subject, 0), Some(Found::Gone))
                || !self.is_readable(view, *task)?
            {
                continue;
            }
            is_slow = true;
            if self.now < at {
                self.push.slow_at = Some(self.push.slow_at.map_or(at, |known| known.min(at)));
            } else {
                self.push.need(subject, at);
            }
        }
        Ok(is_slow)
    }

    /// The note to keep while an edit is on its way, if it can move anything.
    pub(crate) fn note_move(
        &self,
        view: &View<'_>,
        chains: &mut Chains,
        intent: &Intent,
    ) -> Result<Option<Move>> {
        let since = self.push.line.since(intent.id).max(self.now - FRESH);
        let from = match intent.edit {
            Edit::SetSchedule(task, _) => view.server_task(task)?.map(|task| task.schedule),
            _ => None,
        };
        let mut note = Move {
            by: intent.id,
            from,
            before: Vec::new(),
            updated: BTreeMap::new(),
            arrived: None,
            unseen: BTreeSet::new(),
        };
        for task in chains.followers(view, &self.push.line, &self.family, intent)? {
            if self.push.look(Subject::Task(task), since).is_none() {
                note.unseen.insert(task);
            }
            if let Some(known) = view.server_task(task)? {
                note.before.push((task, known.schedule));
                note.updated.extend(view.changed_at(task)?.map(|at| (task, at)));
            }
        }
        Ok(Some(note).filter(|note| !note.before.is_empty()))
    }

    /// Whether new dates of a task come from Wrike itself, because of an edit of the user.
    fn is_by_wrike(
        &self,
        view: &View<'_>,
        note: &Move,
        by: Option<Timestamp>,
        task: TaskId,
    ) -> Result<bool> {
        let changed = view.changed_at(task)?;
        if changed.is_some() && changed == note.updated.get(&task).copied() {
            return Ok(true);
        }
        if let (Some(at), Some(by)) = (changed, by) {
            return Ok((at.as_second() - by.as_second()).abs() <= TOGETHER);
        }
        let look = self.push.looks.get(&Subject::Task(task));
        let left = self.push.left.get(&note.by);
        Ok(matches!((look, left), (Some(look), Some(left)) if look.at - left <= AT_ONCE))
    }

    /// Whether somebody else must have moved a task, although it was in the same second: the moves of
    /// the user cannot have taken it there.
    fn went_elsewhere(
        &self,
        view: &View<'_>,
        note: &Move,
        task: TaskId,
        before: &Schedule,
        after: &Schedule,
    ) -> Result<bool> {
        let calendar = &view.catalog()?.calendar;
        let mut pull = self.push.notes.pulls.get(&task).cloned().unwrap_or_default();
        // The others that are on their way can have moved it already.
        for open in std::iter::once(note).chain(&self.push.notes.moves) {
            let edit = view.intent(open.by)?.edit;
            let (Some(from), Edit::SetSchedule(_, to)) = (&open.from, &edit) else {
                // How far a new link takes a task is not known.
                return Ok(false);
            };
            if open.by != note.by {
                pull.add(from, to, calendar);
            }
        }
        Ok(pull.rules_out(before, after, calendar))
    }

    /// Compares the dates before and after.
    fn close_move(&mut self, view: &View<'_>, note: &Move) -> Result<()> {
        self.push.moved_at = self.now;
        let edit = view.intent(note.by)?.edit;
        let mut others = Vec::new();
        if let Edit::SetSchedule(task, wanted) = edit
            && let Some(now) = view.server_task(task)?.map(|task| task.schedule)
        {
            let given = self.push.notes.given.get(&note.by).copied().unwrap_or(wanted);
            let is_there = self.is_in_place(view, Some(note.by), &now)?;
            let dates = if is_there { now } else { given };
            self.push.notes.rests.insert(task, Rest { dates, can_follow: false });
            let calendar = &view.catalog()?.calendar;
            for (after, _) in &note.before {
                let pull = self.push.notes.pulls.entry(*after).or_default();
                note.from.iter().for_each(|from| pull.add(from, &dates, calendar));
            }
            others.extend((!is_there).then_some(task));
        }
        let mover = edit.task();
        // If the moved task is somewhere else by now, its time is that of a later change.
        let mover = mover.map(|task| view.server_task(task)).transpose()?.flatten();
        let mover = match mover {
            Some(task) if self.is_in_place(view, Some(note.by), &task.schedule)? => Some(task.id),
            _ => None,
        };
        let by = match (note.arrived, mover) {
            (Some(arrived), _) => Some(arrived),
            (None, Some(task)) => view.changed_at(task)?,
            (None, None) => None,
        };
        let mut seen = Vec::new();
        for (task, before) in &note.before {
            if matches!(self.push.look(Subject::Task(*task), 0), Some(Found::Gone)) {
                continue;
            }
            let Some(after) = view.server_task(*task)?.map(|task| task.schedule) else { continue };
            let is_moved = !same_schedule(before, &after);
            let is_by_wrike = !is_moved
                || is_shifted(before, &after)
                    && self.is_by_wrike(view, note, by, *task)?
                    && !self.went_elsewhere(view, note, *task, before, &after)?;
            seen.push((task, before, after, is_moved, is_by_wrike));
        }
        // Wrike also moves what comes after a task that somebody else has changed. By its time and
        // its length that can look the same as what comes of the user's own move.
        for (task, before, after, _, is_by_wrike) in &seen {
            others.extend((!is_by_wrike).then_some(**task));
            let dates = if *is_by_wrike { *after } else { **before };
            self.push.notes.rests.insert(**task, Rest { dates, can_follow: *is_by_wrike });
        }
        let after_others = self.push.chains.after_all(view, &others)?;
        for (task, before, after, is_moved, is_by_wrike) in seen {
            let is_certain =
                is_by_wrike && !note.unseen.contains(task) && !after_others.contains(task);
            let is_ours = !is_moved || is_certain;
            if is_moved && is_ours {
                self.moved_on(view, *task, before, after)?;
            }
            self.watch(view, note, by, is_ours, (*task, *before, after))?;
            if !is_moved && !self.push.notes.watched.contains_key(task) {
                self.push.notes.unmoved.insert(*task, by);
                self.push.unmoved_until.insert(*task, self.now + LATE);
            }
        }
        Ok(())
    }

    /// Wrike moved a task because of an edit. What the user did to it before that builds on the
    /// new dates now.
    fn moved_on(
        &mut self,
        view: &View<'_>,
        task: TaskId,
        before: &Schedule,
        after: Schedule,
    ) -> Result<()> {
        for intent in self.push.line.naming(Entity::Task(task)) {
            if !intent.state.is_live() || intent.entity != Entity::Task(task) {
                continue;
            }
            let seen = match (&intent.edit, intent.slot) {
                (_, Slot::Schedule) => intent.expected.clone(),
                (Edit::DeleteTask(_), _) => match seen_dates(view, intent.id)? {
                    Some(seen) => seen,
                    None => continue,
                },
                _ => continue,
            };
            let known = self.push.notes.moved.get(&intent.id);
            if same_value(Slot::Schedule, &seen, &Value::Schedule(*before))
                || known.is_some_and(|known| same_schedule(known, before))
            {
                self.push.notes.moved.insert(intent.id, after);
            }
        }
        Ok(())
    }
}
