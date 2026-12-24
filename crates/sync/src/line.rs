//! The edits that are not settled, kept in memory in the order they were made.
//!
//! The store is the truth, and it says which edits changed. Reading all of them in every step
//! would make each step slower the more edits wait.

use std::cell::RefCell;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Bound;
use std::sync::Arc;

use api::Id;
use jiff::Timestamp;
use model::{Edit, EditId, TaskId};
use store::{Entity, Intent, IntentState, Store, StoreError, View};

use crate::decide::{COMMENT_HOLD, creates};
use crate::{Ms, Result};

#[derive(Debug, Default)]
pub(crate) struct Line {
    is_loaded: bool,
    edits: BTreeMap<EditId, Arc<Intent>>,
    /// Those that are not up to the user, and creates that are: others wait for them.
    order: BTreeSet<EditId>,
    /// On their way, or with an unknown outcome.
    away: BTreeSet<EditId>,
    /// Which edits name a thing.
    naming: BTreeMap<Entity, BTreeSet<EditId>>,
    /// The edit that makes a thing which Wrike does not have yet.
    makers: BTreeMap<Entity, EditId>,
    /// Edits that bring back a task or a folder and are still going to.
    restores: BTreeSet<EditId>,
    live: usize,
    /// When the engine first knew that an edit wants to go to Wrike, or that the user wants it
    /// again. Reads from before that say nothing about what the user has seen.
    since: BTreeMap<EditId, Ms>,
    /// An id never changes, so each is looked up once. Only a link that is made again gets another.
    remotes: RefCell<BTreeMap<Entity, Id>>,
}

/// Whether an edit can be sent, as far as the edits before it are concerned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Turn {
    Ready,
    /// Something else has to happen first.
    Blocked,
    /// Not before this time.
    NotBefore(Timestamp),
}

/// Whether an edit brings something back.
fn restores(edit: &Edit) -> bool {
    matches!(edit, Edit::RestoreTask(_) | Edit::RestoreFolder(_))
}

/// What an edit keeps other edits from. Many tasks can go into one folder at the same time, so not
/// from a folder that it only names.
pub(crate) fn holds(intent: &Intent) -> impl Iterator<Item = Entity> {
    let is_place = |name: &Entity| matches!(name, Entity::Folder(_));
    intent.names.iter().copied().filter(move |name| *name == intent.entity || !is_place(name))
}

fn is_open(state: IntentState) -> bool {
    state.is_live() || state.needs_attention()
}

impl Line {
    /// Reads what changed. Returns whether anything did.
    pub fn refresh(&mut self, store: &mut Store, now: Ms, wall: Timestamp) -> Result<bool> {
        let mut changed: BTreeSet<EditId> = store.changed_edits().into_iter().collect();
        let view = store.view();
        if !self.is_loaded {
            self.is_loaded = true;
            for intent in view.unsettled()? {
                // The clock on the wall is all that is left to tell how old it is.
                let age = wall.as_millisecond() - intent.created.as_millisecond();
                self.since.insert(intent.id, now - age.clamp(0, COMMENT_HOLD));
                self.put(intent);
            }
            return Ok(true);
        }
        if changed.is_empty() {
            return Ok(false);
        }
        let mut carriers = BTreeSet::new();
        for id in &changed {
            let found = match view.intent(*id) {
                Ok(intent) => Some(intent),
                Err(StoreError::NotFound) => None,
                Err(error) => return Err(error),
            };
            // A create carries later edits of its task, so it changes with them.
            carriers.extend(found.as_ref().and_then(|new| self.makers.get(&new.entity)));
            let was_live = self.edits.get(id).is_some_and(|old| old.state.is_live());
            self.remove(*id);
            if let Some(intent) = found.filter(|intent| is_open(intent.state)) {
                if intent.state.is_live() && !was_live {
                    self.since.insert(*id, now);
                }
                self.put(intent);
            } else {
                self.since.remove(id);
            }
        }
        carriers.retain(|id| !changed.contains(id) && self.edits.contains_key(id));
        changed.clear();
        for id in carriers {
            let intent = view.intent(id)?;
            self.remove(id);
            self.put(intent);
        }
        Ok(true)
    }

    fn put(&mut self, intent: Intent) {
        let id = intent.id;
        let state = intent.state;
        if state.is_live() {
            self.live += 1;
        }
        if state.is_live() || creates(&intent.edit) {
            self.order.insert(id);
        }
        if state.is_live() && state != IntentState::Queued {
            self.away.insert(id);
        }
        if state == IntentState::Queued && restores(&intent.edit) {
            self.restores.insert(id);
        }
        if creates(&intent.edit) {
            self.makers.insert(intent.entity, id);
            self.remotes.get_mut().remove(&intent.entity);
        }
        for name in &intent.names {
            self.naming.entry(*name).or_default().insert(id);
        }
        self.edits.insert(id, Arc::new(intent));
    }

    fn remove(&mut self, id: EditId) {
        let Some(intent) = self.edits.remove(&id) else { return };
        self.live -= usize::from(intent.state.is_live());
        self.order.remove(&id);
        self.away.remove(&id);
        self.restores.remove(&id);
        if self.makers.get(&intent.entity) == Some(&id) {
            self.makers.remove(&intent.entity);
        }
        for name in &intent.names {
            if let Entry::Occupied(mut naming) = self.naming.entry(*name) {
                naming.get_mut().remove(&id);
                if naming.get().is_empty() {
                    naming.remove();
                }
            }
        }
    }

    /// How many edits Wrike has not confirmed yet, without those that wait for the user.
    pub fn pending(&self) -> usize {
        self.live
    }

    /// See the field.
    pub fn since(&self, id: EditId) -> Ms {
        self.since.get(&id).copied().unwrap_or(0)
    }

    pub fn contains(&self, id: EditId) -> bool {
        self.edits.contains_key(&id)
    }

    pub fn get(&self, id: EditId) -> Option<&Arc<Intent>> {
        self.edits.get(&id)
    }

    pub fn all(&self) -> impl Iterator<Item = &Arc<Intent>> {
        self.edits.values()
    }

    pub fn away(&self) -> impl Iterator<Item = &Arc<Intent>> {
        self.away.iter().filter_map(|id| self.edits.get(id))
    }

    /// Everything that names a thing, oldest first.
    pub fn naming(&self, thing: Entity) -> impl DoubleEndedIterator<Item = &Arc<Intent>> {
        self.naming.get(&thing).into_iter().flatten().filter_map(|id| self.edits.get(id))
    }

    /// The edit that makes a thing, as long as Wrike does not have it.
    pub fn maker(&self, thing: Entity) -> Option<&Arc<Intent>> {
        self.makers.get(&thing).and_then(|id| self.edits.get(id))
    }

    /// Whether a task is about to come back from the recycle bin.
    pub fn is_restoring(&self) -> bool {
        self.restoring().next().is_some()
    }

    /// The edits that bring tasks back, as long as they wait or are on their way.
    pub fn restoring(&self) -> impl Iterator<Item = &Arc<Intent>> {
        let waiting = self.restores.iter().filter_map(|id| self.edits.get(id));
        waiting.chain(self.away()).filter(|intent| matches!(intent.edit, Edit::RestoreTask(_)))
    }

    /// Whether an edit waits for something that could not be created. Only the user can go on
    /// then, so other edits do not wait for it.
    pub fn is_stuck(&self, intent: &Intent) -> bool {
        intent.names.iter().any(|name| {
            let maker = self.maker(*name).filter(|maker| maker.id != intent.id);
            maker.is_some_and(|maker| maker.state.needs_attention())
        })
    }

    /// Wrike's id for something.
    pub fn remote(&self, view: &View<'_>, thing: Entity) -> Result<Option<Id>> {
        if let Some(id) = self.remotes.borrow().get(&thing) {
            return Ok(Some(id.clone()));
        }
        let found = view.remote_id(thing)?;
        if let Some(id) = &found {
            self.remotes.borrow_mut().insert(thing, id.clone());
        }
        Ok(found)
    }

    /// Goes through the edits from the oldest on and says which can be sent. The rules are those
    /// of [`View::sendable`], which reads everything at once.
    pub fn walk(&self, now: Timestamp) -> Walk<'_> {
        let mut busy = HashSet::new();
        for intent in self.away() {
            busy.extend(holds(intent));
        }
        let restored = self.restores.iter().filter_map(|id| self.edits.get(id));
        Walk {
            line: self,
            now,
            last: None,
            busy,
            restored: restored.map(|intent| intent.entity).collect(),
            stuck: HashSet::new(),
            coming: HashSet::new(),
            in_use: HashSet::new(),
            used: HashSet::new(),
        }
    }

    /// Compares what is remembered with the store. For tests, because it reads everything.
    pub fn verify(&self, view: &View<'_>, now: Timestamp) -> Result<()> {
        let wrong = |what: String| Err(StoreError::Damaged(what));
        let known = |intent: &Intent| {
            let mut intent = intent.clone();
            // Depends on whether Wrike has the neighbor, and is read again before it is sent.
            if let Edit::CreateTask(new) = &mut intent.edit {
                new.place = None;
            }
            intent
        };
        let there: Vec<Intent> = view.unsettled()?.iter().map(known).collect();
        let here: Vec<Intent> = self.edits.values().map(|intent| known(intent)).collect();
        if let Some((a, b)) = there.iter().zip(&here).find(|(a, b)| a != b) {
            return wrong(format!("the store has {a:#?}, remembered was {b:#?}"));
        }
        if there.len() != self.edits.len() || view.pending_count()? != self.live {
            return wrong(format!("{} edits wait, not {}", there.len(), self.edits.len()));
        }
        let mut ready = Vec::new();
        let mut walk = self.walk(now);
        while let Some((intent, turn)) = walk.next(view)? {
            if turn == Some(Turn::Ready) {
                ready.push(intent.id);
            }
        }
        let sendable: Vec<EditId> = view.sendable(now)?.iter().map(|intent| intent.id).collect();
        if ready != sendable {
            return wrong(format!("{sendable:?} can be sent, not {ready:?}"));
        }
        Ok(())
    }
}

/// See [`Line::walk`].
#[derive(Debug)]
pub(crate) struct Walk<'a> {
    line: &'a Line,
    now: Timestamp,
    last: Option<EditId>,
    /// Things that an edit is on its way for, or that an earlier edit waits for.
    busy: HashSet<Entity>,
    /// Tasks and folders that are to be brought back first.
    restored: HashSet<Entity>,
    /// New things that only go on after a decision of the user.
    stuck: HashSet<Entity>,
    /// New tasks that will soon have an id.
    coming: HashSet<TaskId>,
    /// Folders that earlier edits have to do with.
    in_use: HashSet<Entity>,
    used: HashSet<Entity>,
}

impl<'a> Walk<'a> {
    /// The next edit, without a turn if it is on its way or up to the user.
    pub fn next(&mut self, view: &View<'_>) -> Result<Option<(&'a Arc<Intent>, Option<Turn>)>> {
        let from = self.last.map_or(Bound::Unbounded, Bound::Excluded);
        let next = self.line.order.range((from, Bound::Unbounded)).next();
        let Some((id, intent)) = next.and_then(|id| self.line.edits.get_key_value(id)) else {
            return Ok(None);
        };
        self.last = Some(*id);
        Ok(Some((intent, self.turn(view, intent)?)))
    }

    fn turn(&mut self, view: &View<'_>, intent: &Intent) -> Result<Option<Turn>> {
        let own = intent.entity;
        let makes = creates(&intent.edit);
        let mut unplaced = false;
        if let (Edit::CreateTask(_), Entity::Task(task)) = (&intent.edit, own) {
            unplaced = intent.beside.is_some_and(|anchor| self.coming.contains(&anchor));
            if intent.state.is_live() {
                self.coming.insert(task);
            }
        }
        let is_early = matches!(intent.edit, Edit::DeleteFolder(_)) && self.in_use.contains(&own);
        if intent.state.is_live() {
            let is_folder = |name: &&Entity| matches!(name, Entity::Folder(_));
            self.in_use.extend(intent.names.iter().filter(is_folder));
        }
        if intent.state != IntentState::Queued {
            if intent.state.needs_attention() && makes {
                self.stuck.insert(own);
            }
            return Ok(None);
        }
        let any = |of: &HashSet<Entity>| intent.names.iter().any(|name| of.contains(name));
        let brings_back = restores(&intent.edit);
        let mut others = intent.names.iter().filter(|name| !(brings_back && **name == own));
        if others.any(|name| self.restored.contains(name)) {
            return Ok(Some(Turn::Blocked));
        }
        let later = intent.next_at.filter(|at| *at > self.now);
        let too_early =
            is_early || matches!(intent.edit, Edit::DeleteTask(_)) && self.used.contains(&own);
        if later.is_some() || unplaced || too_early || any(&self.busy) {
            self.busy.extend(holds(intent));
            return Ok(Some(later.map_or(Turn::Blocked, Turn::NotBefore)));
        }
        let mut is_nameless = false;
        for name in intent.names.iter().filter(|name| !(makes && **name == own)) {
            is_nameless |=
                self.line.makers.contains_key(name) || self.line.remote(view, *name)?.is_none();
        }
        if is_nameless {
            // It waits for a create. Other edits of the tasks it names need not wait for it, and
            // if that create needs the user, neither do later ones of the same task.
            if !any(&self.stuck) {
                self.busy.insert(own);
            } else if makes {
                self.stuck.insert(own);
                self.coming.retain(|task| Entity::Task(*task) != own);
            }
            return Ok(Some(Turn::Blocked));
        }
        self.used.extend(intent.names.iter().copied());
        Ok(Some(Turn::Ready))
    }
}
