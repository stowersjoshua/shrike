//! Sending the user's edits.
//!
//! Every edit is judged again and again until it is settled: read what Wrike has, compare, send,
//! and after a lost answer read again. The store remembers how far each edit is.

use std::collections::{BTreeMap, BTreeSet};

use api::{Id, Reply, Request};
use model::{Edit, EditId, LinkId, TaskId};
use store::{Confirmed, Entity, Intent, IntentState, Slot, Store, StoreError, View};

use crate::answers::Failure;
use crate::decide::{Judge, Outcome, Verdict, creates, named, subject};
use crate::job::{Flight, Found, Job, Look, Subject, Want, What};
use crate::marks::Notes;
use crate::moves::{Moves, note};
use crate::rng::backoff;
use crate::translate::{self, moves_task, shares_request};
use crate::{Engine, MINUTE, Ms, Priority, Result, SECOND};

/// Writes on their way at once.
const PARALLEL_WRITES: usize = 3;
/// Edits to work on at once. The rest waits in the store.
const MOST_AT_ONCE: usize = 60;

#[derive(Debug, Default)]
pub(crate) struct Push {
    pub notes: Notes,
    pub saved: Notes,
    /// When the answer to an edit was given up. Missing for edits from before the start.
    pub lost: BTreeMap<EditId, Ms>,
    /// Edits that Wrike refused, and why.
    pub refused: BTreeMap<EditId, (Ms, String)>,
    /// Edits that get a request of their own, because one of several was refused.
    alone: BTreeSet<EditId>,
    /// New tasks that Wrike refused next to their neighbor, so they are sent without a place.
    unplaced: BTreeSet<EditId>,
    /// The latest reads.
    pub looks: BTreeMap<Subject, Look>,
    /// What edits wait for, and since when an answer counts.
    pub needs: BTreeMap<Subject, Ms>,
    pub settled_at: BTreeMap<EditId, Ms>,
    /// When a task was last brought back from the recycle bin.
    pub restored_at: Option<Ms>,
    /// The later task of links that the user changed.
    pub successors: BTreeMap<LinkId, TaskId>,
    /// Creates that were not found among the living tasks, and when that was asked.
    not_alive: BTreeMap<EditId, Ms>,
}

impl Push {
    pub fn new(notes: Notes) -> Self {
        Self { saved: notes.clone(), notes, ..Self::default() }
    }

    /// What a read has shown, if it was asked at this time or later.
    pub fn look(&self, subject: Subject, since: Ms) -> Option<&Found> {
        self.looks.get(&subject).filter(|look| look.at >= since).map(|look| &look.found)
    }

    pub fn need(&mut self, subject: Subject, since: Ms) {
        let known = self.needs.entry(subject).or_insert(since);
        *known = (*known).max(since);
    }
}

impl Engine {
    /// Notes what a read has shown.
    pub(crate) fn saw(&mut self, subject: Subject, at: Ms, found: Found) {
        if self.push.looks.get(&subject).is_none_or(|look| look.at <= at) {
            self.push.looks.insert(subject, Look { at, found });
        }
    }

    pub(crate) fn start_push(&mut self, store: &mut Store) -> Result<()> {
        let mut lost = Vec::new();
        for intent in store.view().unsettled()? {
            if intent.state == IntentState::Sending {
                lost.push(intent.id);
            }
        }
        if lost.is_empty() { Ok(()) } else { self.write(store, |_, tx| tx.mark_uncertain(&lost)) }
    }

    /// Lets edits go that wait for a time far in the future.
    pub(crate) fn release_waiting_edits(&mut self, store: &mut Store) -> Result<()> {
        let mut waiting = Vec::new();
        for intent in store.view().unsettled()? {
            if intent.state == IntentState::Queued && intent.next_at.is_some() {
                waiting.push(intent.id);
            }
        }
        if waiting.is_empty() {
            return Ok(());
        }
        self.write(store, |_, tx| tx.requeue(&waiting, None, true))
    }

    /// Settles what can be settled from what we know, notes what has to be read, and returns the
    /// edits that can be sent, one group per request.
    pub(crate) fn settle_edits(&mut self, store: &mut Store) -> Result<Vec<Vec<EditId>>> {
        loop {
            let all = store.view().unsettled()?;
            self.push.needs.clear();
            self.follow_moves(store, &all)?;
            self.forget_settled(&all);
            if all.is_empty() {
                return Ok(Vec::new());
            }
            self.note_successors(store, &all)?;
            let verdicts = self.judge(store, &all)?;
            let mut outcomes = Vec::new();
            let mut ready = Vec::new();
            for (intent, verdict) in verdicts {
                match verdict {
                    Verdict::Wait => {}
                    Verdict::Look(subject, since) => self.push.need(subject, since),
                    Verdict::Later(at) => self.wake_at(at),
                    Verdict::Send => ready.push(intent),
                    Verdict::Do(outcome) => outcomes.push((intent, outcome)),
                }
            }
            if outcomes.is_empty() {
                return Ok(self.groups(&ready));
            }
            self.carry_out(store, outcomes)?;
        }
    }

    fn judge<'i>(&self, store: &Store, all: &'i [Intent]) -> Result<Vec<(&'i Intent, Verdict)>> {
        let view = store.view();
        let me = match view.catalog()?.me {
            Some(me) => view.remote_contact(me)?,
            None => None,
        };
        let mut judge = Judge {
            now: self.now,
            wall: self.wall.as_millisecond(),
            view: &view,
            push: &self.push,
            all,
            moves: Moves::new(&self.push.notes.moves, &self.push.successors),
            me,
            suspects: self.reads.suspects.keys().copied().collect(),
        };
        let sendable: BTreeSet<EditId> =
            view.sendable(self.wall)?.into_iter().map(|intent| intent.id).collect();
        let mut verdicts = Vec::new();
        let mut busy = 0;
        let mut begun = BTreeSet::new();
        for intent in all {
            let verdict = match intent.state {
                IntentState::Uncertain => judge.uncertain(intent)?,
                IntentState::Queued if sendable.contains(&intent.id) => {
                    // All edits of a task are looked at together, because some have to stay
                    // together.
                    if busy >= MOST_AT_ONCE && !begun.contains(&intent.entity) {
                        continue;
                    }
                    begun.insert(intent.entity);
                    judge.queued(intent)?
                }
                _ => judge.due(intent).map_or(Verdict::Wait, Verdict::Later),
            };
            if matches!(verdict, Verdict::Look(..) | Verdict::Send) {
                busy += 1;
            }
            verdicts.push((intent, verdict));
        }

        // A task must not lose its last place before it gets the new one.
        let mut incomplete = BTreeSet::new();
        for intent in all.iter().filter(|i| i.state.is_live() && moves_task(&i.edit)) {
            let is_ready = verdicts.iter().any(|(judged, verdict)| {
                judged.id == intent.id && matches!(verdict, Verdict::Send | Verdict::Do(_))
            });
            if !is_ready {
                incomplete.insert(intent.entity);
            }
        }
        for (intent, verdict) in &mut verdicts {
            let is_held = moves_task(&intent.edit) && incomplete.contains(&intent.entity);
            if is_held && matches!(verdict, Verdict::Send) {
                *verdict = Verdict::Wait;
            }
        }
        Ok(verdicts)
    }

    /// Puts edits of one task into one request, and lets only one request at a time name a task.
    fn groups(&self, ready: &[&Intent]) -> Vec<Vec<EditId>> {
        let flying = self.flights.values().filter(|f| matches!(f.job, Job::Write(_))).count();
        let mut taken: BTreeSet<Entity> = BTreeSet::new();
        let mut grouped = BTreeSet::new();
        let mut groups = Vec::new();
        for first in ready {
            if groups.len() + flying >= PARALLEL_WRITES {
                break;
            }
            if grouped.contains(&first.id) {
                continue;
            }
            let fits = |other: &&&Intent| {
                let is_alone = |intent: &Intent| self.push.alone.contains(&intent.id);
                let both_move = moves_task(&first.edit) && moves_task(&other.edit);
                other.id == first.id
                    || (other.entity == first.entity
                        && shares_request(&first.edit)
                        && shares_request(&other.edit)
                        && (both_move || !is_alone(first) && !is_alone(other)))
            };
            let group: Vec<&&Intent> = ready.iter().filter(fits).collect();
            let mut entities: BTreeSet<Entity> = group.iter().map(|intent| intent.entity).collect();
            for intent in &group {
                entities.extend(named(&intent.edit).into_iter().map(Entity::Task));
            }
            grouped.extend(group.iter().map(|intent| intent.id));
            if entities.is_disjoint(&taken) {
                groups.push(group.iter().map(|intent| intent.id).collect());
            }
            // Also if the group has to wait: then what comes after it waits as well.
            taken.extend(entities);
        }
        groups
    }

    fn carry_out(&mut self, store: &mut Store, outcomes: Vec<(&Intent, Outcome)>) -> Result<()> {
        for (intent, outcome) in outcomes {
            // Settling an earlier one can change this one.
            if !store.view().intent(intent.id)?.state.is_live() {
                continue;
            }
            let edit = [intent.id];
            let is_settled = !matches!(outcome, Outcome::Again | Outcome::Aside(_));
            let attempts = intent.attempts.max(1);
            let wait = backoff(&mut self.rng, attempts, SECOND, 2 * MINUTE);
            let next = self.wall.checked_add(jiff::SignedDuration::from_millis(wait)).ok();
            self.write(store, |engine, tx| {
                match &outcome {
                    Outcome::Seen => tx.acknowledge(&edit, &Confirmed::Seen)?,
                    Outcome::Removed => tx.acknowledge(&edit, &Confirmed::Removed)?,
                    Outcome::Link(link) => tx.acknowledge(&edit, &Confirmed::Link(link))?,
                    Outcome::Comment(comment) => {
                        engine.push.notes.ours.insert(comment.id.clone());
                        tx.acknowledge(&edit, &Confirmed::Comment(comment))?;
                    }
                    Outcome::File(file) => {
                        engine.push.notes.ours.insert(file.id.clone());
                        tx.acknowledge(&edit, &Confirmed::Attachment(file))?;
                    }
                    Outcome::Again => tx.requeue(&edit, next, true)?,
                    Outcome::Aside(trouble) => tx.set_aside(&edit, trouble)?,
                }
                Ok(())
            })?;
            self.push.lost.remove(&intent.id);
            self.push.refused.remove(&intent.id);
            self.push.alone.remove(&intent.id);
            if is_settled {
                self.edit_settled(store, intent)?;
            }
        }
        Ok(())
    }

    /// Wrike has an edit now. Notes what that changes for others.
    fn edit_settled(&mut self, store: &Store, intent: &Intent) -> Result<()> {
        self.push.settled_at.insert(intent.id, self.now);
        self.push.lost.remove(&intent.id);
        self.push.alone.remove(&intent.id);
        if let Some(subject) = subject(intent).filter(|s| !matches!(s, Subject::Task(_))) {
            self.push.looks.remove(&subject);
        }
        if let (Entity::Task(task), Slot::Exists) = (intent.entity, intent.slot)
            && !creates(&intent.edit)
        {
            // Its subtasks may have gone or come back with it.
            if let Some(remote) = store.view().remote_id(Entity::Task(task))? {
                self.probe_subtasks(&remote);
                self.marks.probe.insert(remote);
            }
            if matches!(intent.edit, Edit::RestoreTask(_)) {
                self.push.restored_at = Some(self.now);
            }
        }
        if let Edit::AddAttachment { task, .. } = &intent.edit
            && self.task == Some(*task)
        {
            self.forget_done(&[What::OpenFiles]);
        }
        Ok(())
    }

    /// Drops notes about edits that are settled.
    fn forget_settled(&mut self, all: &[Intent]) {
        let open: BTreeSet<EditId> = all.iter().map(|intent| intent.id).collect();
        let push = &mut self.push;
        push.notes.before.retain(|id, _| open.contains(id));
        push.notes.moved.retain(|id, _| open.contains(id));
        push.lost.retain(|id, _| open.contains(id));
        push.refused.retain(|id, _| open.contains(id));
        push.alone.retain(|id| open.contains(id));
        push.unplaced.retain(|id| open.contains(id));
        push.not_alive.retain(|id, _| open.contains(id));
        if push.notes.before.is_empty() {
            push.notes.ours.clear();
        }
        let moving: BTreeSet<EditId> = push.notes.moves.iter().map(|note| note.by).collect();
        push.settled_at.retain(|id, _| moving.contains(id));
        if all.is_empty() {
            push.successors.clear();
        }
        let old = self.now - 10 * MINUTE;
        push.looks.retain(|subject, look| {
            // The search for a new task has two steps, and there can be a long time in between.
            // It counts from the first one.
            let is_search = matches!(subject, Subject::Created(edit) if open.contains(edit));
            is_search || look.at >= old
        });
    }

    /// Reads that edits wait for, other than tasks and links by id.
    pub(crate) fn want_looks(&self, wants: &mut Vec<Want>) {
        for (subject, since) in &self.push.needs {
            let job = match *subject {
                Subject::Task(_) | Subject::Link(_) => continue,
                Subject::LinksOf(task) => Job::LinksOf(task),
                Subject::Comment(comment) => Job::Comment(comment),
                Subject::Comments(task) => Job::Comments(task),
                Subject::Replies(comment) => Job::Replies(comment),
                Subject::Files(task) => Job::Files(task),
                Subject::Created(edit) => {
                    let alive = self.push.not_alive.get(&edit);
                    Job::Created(edit, alive.is_some_and(|at| at >= since))
                }
            };
            wants.push(Want { priority: Priority::Write, job });
        }
    }

    /// No task with the mark of a create was in the answer.
    pub(crate) fn not_created(&mut self, edit: EditId, bin: bool, asked: Ms) {
        if !bin && self.marks.recycle_bin.is_some() {
            self.push.not_alive.insert(edit, asked);
            return;
        }
        let at = if bin { self.push.not_alive.get(&edit).copied() } else { Some(asked) };
        self.saw(Subject::Created(edit), at.unwrap_or(asked), Found::Gone);
    }

    /// Records that edits leave, and makes the request for them.
    pub(crate) fn send_edits(
        &mut self,
        store: &mut Store,
        edits: &[EditId],
    ) -> Result<Option<Request>> {
        let view = store.view();
        let mut intents = Vec::new();
        for id in edits {
            let mut intent = view.intent(*id)?;
            if let Edit::CreateTask(new) = &mut intent.edit
                && self.push.unplaced.contains(id)
            {
                new.place = None;
            }
            intents.push(intent);
        }
        let request = match translate::request(&view, &intents)? {
            Ok(request) => request,
            Err(reason) => {
                self.push_refused(store, &intents, reason)?;
                return Ok(None);
            }
        };
        let mut before = BTreeMap::new();
        let mut moves = Vec::new();
        for intent in &intents {
            if matches!(intent.edit, Edit::AddComment { .. } | Edit::AddAttachment { .. }) {
                before.insert(intent.id, self.alike(&view, &intents, intent)?);
            }
            moves.extend(note(&view, &self.push.successors, intent)?);
        }
        self.write(store, |engine, tx| {
            let notes = &mut engine.push.notes;
            for (id, alike) in before {
                let known = notes.before.entry(id).or_default();
                known.extend(alike);
                known.sort();
                known.dedup();
            }
            notes.moves.extend(moves);
            tx.mark_sending(edits)
        })?;
        Ok(Some(request))
    }

    fn alike(&self, view: &View<'_>, all: &[Intent], intent: &Intent) -> Result<Vec<Id>> {
        let me = match view.catalog()?.me {
            Some(me) => view.remote_contact(me)?,
            None => None,
        };
        let judge = Judge {
            now: self.now,
            wall: self.wall.as_millisecond(),
            view,
            push: &self.push,
            all,
            moves: Moves::new(&[], &self.push.successors),
            me,
            suspects: BTreeSet::new(),
        };
        Ok(judge.alike_before(intent))
    }

    fn push_refused(&mut self, store: &mut Store, edits: &[Intent], reason: String) -> Result<()> {
        let ids: Vec<EditId> = edits.iter().map(|intent| intent.id).collect();
        self.write(store, |_, tx| tx.requeue(&ids, None, true))?;
        if let [Intent { id, edit: Edit::CreateTask(new), .. }] = edits
            && let Some((neighbor, _)) = new.place
            && self.push.unplaced.insert(*id)
        {
            // The neighbor may be gone. Its place matters less than the task, and if something
            // else is wrong, Wrike refuses again.
            self.marks.probe.extend(store.view().remote_id(Entity::Task(neighbor))?);
            self.wake_at(self.now + 1);
            return Ok(());
        }
        let stay_together = edits.iter().all(|intent| moves_task(&intent.edit));
        for id in ids {
            if edits.len() > 1 && !stay_together {
                // Find out which of them it was.
                self.push.alone.insert(id);
            } else {
                self.push.refused.insert(id, (self.now, reason.clone()));
            }
        }
        // There may be nothing else that leads to the next step.
        self.wake_at(self.now + 1);
        Ok(())
    }

    /// The answer to a write.
    pub(crate) fn wrote(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        edits: &[EditId],
        answer: Result<Reply, Failure>,
    ) -> Result<()> {
        // A list that showed the mark of a new task can have been faster.
        let mut intents = Vec::new();
        for id in edits {
            match store.view().intent(*id) {
                Ok(intent) if intent.state == IntentState::Sending => intents.push(intent),
                Ok(_) | Err(StoreError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        if intents.is_empty() {
            return Ok(());
        }
        let ids: Vec<EditId> = intents.iter().map(|intent| intent.id).collect();
        let failure = match answer {
            Ok(reply) => match self.confirm(store, flight, &intents, &reply)? {
                true => return Ok(()),
                false => Failure::Unclear(None),
            },
            Err(failure) => failure,
        };
        match failure {
            Failure::NotSent | Failure::SlowDown | Failure::SignIn => {
                self.write(store, |_, tx| tx.requeue(&ids, None, false))
            }
            Failure::Refused(reason) => self.push_refused(store, &intents, reason),
            Failure::Unclear(_) => {
                self.push.lost.extend(ids.iter().map(|id| (*id, self.now)));
                self.write(store, |_, tx| tx.mark_uncertain(&ids))
            }
        }
    }

    /// Returns false if the answer does not fit.
    fn confirm(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        intents: &[Intent],
        reply: &Reply,
    ) -> Result<bool> {
        let confirmed = match reply {
            Reply::Tasks(page) => page.items.first().map(Confirmed::Task),
            Reply::Dependencies(links) => links.first().map(Confirmed::Link),
            Reply::Comments(comments) => comments.first().map(Confirmed::Comment),
            Reply::Attachments(files) => files.first().map(Confirmed::Attachment),
            Reply::Deleted => Some(Confirmed::Removed),
            _ => None,
        };
        let entity = intents.first().map(|intent| intent.entity);
        let fits = matches!(
            (&confirmed, entity),
            (Some(Confirmed::Task(_)), Some(Entity::Task(_)))
                | (Some(Confirmed::Link(_)), Some(Entity::Link(_)))
                | (Some(Confirmed::Comment(_)), Some(Entity::Comment(_)))
                | (Some(Confirmed::Attachment(_)), Some(Entity::Attachment(_)))
                | (Some(Confirmed::Removed), Some(Entity::Link(_) | Entity::Comment(_)))
        );
        let Some(confirmed) = confirmed.filter(|_| fits) else { return Ok(false) };
        let ids: Vec<EditId> = intents.iter().map(|intent| intent.id).collect();
        self.write(store, |engine, tx| {
            match confirmed {
                Confirmed::Comment(comment) => {
                    engine.push.notes.ours.insert(comment.id.clone());
                }
                Confirmed::Attachment(file) => {
                    engine.push.notes.ours.insert(file.id.clone());
                }
                Confirmed::Task(task) if task.description.is_none() || task.dates.is_none() => {
                    // Wrike promises a complete answer. In case it is not, ask.
                    engine.marks.probe.insert(task.id.clone());
                }
                Confirmed::Task(task) if task.scope.as_ref().is_some_and(|s| s.is_deleted()) => {
                    // A task that leaves its last place can end up in the recycle bin, and Wrike
                    // no longer names its subtasks.
                    engine.probe_subtasks(&task.id);
                }
                _ => {}
            }
            tx.acknowledge(&ids, &confirmed)
        })?;
        for intent in intents {
            self.edit_settled(store, intent)?;
        }
        if let (Confirmed::Task(told), Some(Entity::Task(task))) = (confirmed, entity) {
            self.family.note(told);
            self.saw(Subject::Task(task), flight.at, Found::Stored);
        }
        Ok(true)
    }
}
