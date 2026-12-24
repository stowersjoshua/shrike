//! Sending the user's edits.
//!
//! Every edit is judged again and again until it is settled: read what Wrike has, compare, send,
//! and after a lost answer read again. The store remembers how far each edit is.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use api::{Id, Reply, Request};
use jiff::{SignedDuration, Timestamp};
use model::{Edit, EditId, TaskId};
use store::{
    Confirmed, Entity, Intent, IntentState, RequestNo, Slot, Store, StoreError, Trouble, Tx, Value,
};

use crate::answers::Failure;
use crate::decide::{JUST_READ, Outcome, about, creates, subject};
use crate::job::{Flight, Found, Job, Look, Subject, Want, What};
use crate::line::Line;
use crate::marks::Notes;
use crate::moves::Chains;
use crate::plan::Plan;
use crate::rng::backoff;
use crate::same::{kept_the_old, kept_the_old_dates, same_schedule};
use crate::translate::{self, moves_task};
use crate::{Engine, LONGEST_WAIT, MINUTE, Ms, Priority, Result, SECOND};

/// After this many answers with the old value, the user is asked.
const MOST_KEPT: u32 = 2;
const KEPT: &str = "Wrike accepted this change, but kept the old value, twice. \
    You may not be allowed to change it. Look at the task in Wrike, then try again or discard \
    the change.";

#[derive(Debug, Default)]
pub(crate) struct Push {
    /// All edits that are not settled.
    pub line: Line,
    pub chains: Chains,
    pub plan: Plan,
    /// Something happened that can change the plan.
    pub is_stirred: bool,
    /// When old reads were last forgotten.
    tidied_at: Ms,
    pub notes: Notes,
    pub saved: Notes,
    /// When the answer to an edit was given up. Missing for edits from before the start.
    pub lost: BTreeMap<EditId, Ms>,
    /// Edits that Wrike refused, and why.
    pub refused: BTreeMap<EditId, (Ms, String)>,
    /// Edits that get a request of their own, because one of several was refused.
    pub alone: BTreeSet<EditId>,
    /// When edits left that can move other tasks. Missing for those from before the start.
    pub left: BTreeMap<EditId, Ms>,
    /// How often Wrike answered to an edit as if all were well, but with the old value.
    kept: BTreeMap<EditId, u32>,
    /// New tasks that Wrike refused next to their neighbor, so they are sent without a place.
    unplaced: BTreeSet<EditId>,
    /// The latest reads.
    pub looks: BTreeMap<Subject, Look>,
    /// When something new last got into a list that is read, because of an edit. A list that was
    /// asked for before may not have it.
    pub made: BTreeMap<Subject, Ms>,
    /// What edits wait for, and since when an answer counts.
    pub needs: BTreeMap<Subject, Ms>,
    /// Links that the latest answer about a task names and that were not read since. Nobody knows
    /// yet which tasks they move.
    pub unknown_links: BTreeMap<TaskId, BTreeSet<Id>>,
    /// Those of them that an edit waits for.
    pub needed_links: BTreeSet<Id>,
    pub settled_at: BTreeMap<EditId, Ms>,
    /// How long to watch a task that can have moved. A look from after that is the last word.
    pub watch_until: BTreeMap<TaskId, Ms>,
    /// The same for tasks that Wrike has not moved yet.
    pub unmoved_until: BTreeMap<TaskId, Ms>,
    /// Watched tasks whose dates were sent again already, and how often.
    pub sent_again: BTreeMap<TaskId, u32>,
    /// When all was last known that came of a move.
    pub moved_at: Ms,
    /// When dates are due that are not sent again at once.
    pub calm_at: Option<Ms>,
    /// When to look once more at tasks that did not move with another one, as they should have.
    pub slow_at: Option<Ms>,
    /// When a task was last brought back from the recycle bin.
    pub restored_at: Option<Ms>,
    /// When Wrike last took in an edit of the user that can move other tasks.
    pub pushed_at: Option<Ms>,
    /// Tasks that came back and name links that were not read since. Those can have come back with
    /// them, and until they are read, nobody knows which tasks move them.
    pub restored: BTreeSet<TaskId>,
    /// How far Wrike's clock is ahead of ours, as the last quick answer to an edit showed.
    ahead: Option<SignedDuration>,
    /// Creates that were not found among the living tasks, and when that was asked.
    not_alive: BTreeMap<EditId, Ms>,
}

impl Push {
    pub fn new(notes: Notes) -> Self {
        Self { saved: notes.clone(), notes, ..Self::default() }
    }

    /// What Wrike's clock shows now, give or take a few seconds.
    pub fn wrike_time(&self, wall: Timestamp) -> Option<Timestamp> {
        self.ahead.map(|ahead| wall.saturating_add(ahead).unwrap_or(wall))
    }

    /// What a read has shown, if it was asked at this time or later.
    pub fn look(&self, subject: Subject, since: Ms) -> Option<&Found> {
        self.looks.get(&subject).filter(|look| look.at >= since).map(|look| &look.found)
    }

    /// The request that answers this. Tasks and links are read in batches, so not here.
    pub fn job_for(&self, subject: Subject, since: Ms) -> Option<Job> {
        Some(match subject {
            Subject::Task(_) | Subject::Link(_) => return None,
            Subject::LinksOf(task) => Job::LinksOf(task),
            Subject::Comment(comment) => Job::Comment(comment),
            Subject::Comments(task) => Job::Comments(task),
            Subject::Replies(comment) => Job::Replies(comment),
            Subject::Files(task) => Job::Files(task),
            Subject::Folder(folder) => Job::OneFolder(folder),
            Subject::Inside(folder) => Job::Inside(folder),
            Subject::Created(edit) if self.makes_folder(edit) => Job::CreatedFolders,
            Subject::Created(edit) => {
                Job::Created(edit, self.not_alive.get(&edit).is_some_and(|at| *at >= since))
            }
        })
    }

    pub fn makes_folder(&self, edit: EditId) -> bool {
        self.line.get(edit).is_some_and(|edit| matches!(edit.entity, Entity::Folder(_)))
    }

    pub fn need(&mut self, subject: Subject, since: Ms) {
        let known = self.needs.entry(subject).or_insert(since);
        *known = (*known).max(since);
    }
}

impl Engine {
    /// Notes what a read has shown.
    pub(crate) fn saw(&mut self, subject: Subject, at: Ms, found: Found) {
        let is_too_old = self.push.made.get(&subject).is_some_and(|made| at < *made);
        if !is_too_old && self.push.looks.get(&subject).is_none_or(|look| look.at <= at) {
            let before = self.push.looks.get(&subject).map_or(0, |look| look.slow);
            let slow = if self.now - at > JUST_READ { before + 1 } else { 0 };
            self.push.looks.insert(subject, Look { at, came: self.now, found, slow });
        }
    }

    pub(crate) fn start_push(&mut self, store: &mut Store) -> Result<()> {
        self.push.is_stirred = true;
        self.push.line.refresh(store, self.now, self.wall)?;
        let sending = self.push.line.away().filter(|edit| edit.state == IntentState::Sending);
        let lost: Vec<EditId> = sending.map(|edit| edit.id).collect();
        if lost.is_empty() { Ok(()) } else { self.write(store, |_, tx| tx.mark_uncertain(&lost)) }
    }

    pub(crate) fn carry_out(
        &mut self,
        store: &mut Store,
        outcomes: Vec<(Arc<Intent>, Outcome)>,
    ) -> Result<()> {
        for (intent, outcome) in outcomes {
            // Settling an earlier one can change this one.
            if !store.view().intent(intent.id)?.state.is_live() {
                continue;
            }
            let edit = [intent.id];
            let is_settled =
                !matches!(outcome, Outcome::Again | Outcome::Aside(_) | Outcome::Drop { .. });
            let attempts = intent.attempts.max(1);
            let wait = backoff(&mut self.rng, attempts, SECOND, LONGEST_WAIT);
            let next = self.wall.checked_add(jiff::SignedDuration::from_millis(wait)).ok();
            self.write(store, |engine, tx| {
                match &outcome {
                    Outcome::Seen => tx.acknowledge(&edit, &Confirmed::Seen, None)?,
                    Outcome::Removed => tx.acknowledge(&edit, &Confirmed::Removed, None)?,
                    Outcome::Link(link) => tx.acknowledge(&edit, &Confirmed::Link(link), None)?,
                    Outcome::Comment(comment) => {
                        engine.push.notes.ours.insert(comment.id.clone());
                        tx.acknowledge(&edit, &Confirmed::Comment(comment), None)?;
                    }
                    Outcome::File(file) => {
                        engine.push.notes.ours.insert(file.id.clone());
                        tx.acknowledge(&edit, &Confirmed::Attachment(file), None)?;
                    }
                    Outcome::Again => {
                        engine.push.notes.sent.remove(&intent.id);
                        tx.requeue(&edit, next, true)?;
                    }
                    Outcome::Aside(trouble) => tx.set_aside(&edit, trouble)?,
                    Outcome::Drop { is_replaced } => tx.drop_links(&edit, *is_replaced)?,
                }
                if is_settled { engine.has_dates(&tx.view()?, &intent, None) } else { Ok(()) }
            })?;
            self.push.lost.remove(&intent.id);
            self.push.refused.remove(&intent.id);
            self.push.alone.remove(&intent.id);
            if is_settled {
                self.edit_settled(store, &intent)?;
            }
            if let (Outcome::Aside(_), Some(subject)) = (&outcome, subject(&intent)) {
                // If the user wants to try again, it has to be tried.
                self.hope_again(store, subject)?;
            }
        }
        Ok(())
    }

    /// Wrike has an edit now. Notes what that changes for others.
    fn edit_settled(&mut self, store: &Store, intent: &Intent) -> Result<()> {
        self.push.settled_at.insert(intent.id, self.now);
        self.push.lost.remove(&intent.id);
        self.push.alone.remove(&intent.id);
        // Links that come back wait after such an edit, but not if no other task depends on it.
        let mut moves = self.push.notes.moves.iter();
        if !intent.comes_back && moves.any(|open| open.by == intent.id && !open.before.is_empty()) {
            self.push.pushed_at = Some(self.now);
        }
        if let Some(subject) = subject(intent).filter(|s| !matches!(s, Subject::Task(_))) {
            self.push.looks.remove(&subject);
            if creates(&intent.edit) {
                self.push.made.insert(subject, self.now);
            }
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
                self.push.restored.insert(task);
            }
        }
        self.folders_settled(store, intent)?;
        if let Edit::AddAttachment { task, .. } = &intent.edit
            && self.task == Some(*task)
        {
            self.forget_done(&[What::OpenFiles]);
        }
        Ok(())
    }

    /// Drops notes about edits that are settled.
    pub(crate) fn forget_settled(&mut self) {
        let push = &mut self.push;
        let line = &push.line;
        push.notes.before.retain(|id, _| line.contains(*id));
        push.notes.moved.retain(|id, _| line.contains(*id));
        push.notes.sent.retain(|id, _| line.contains(*id));
        push.lost.retain(|id, _| line.contains(*id));
        push.refused.retain(|id, _| line.contains(*id));
        push.alone.retain(|id| line.contains(*id));
        push.kept.retain(|id, _| line.contains(*id));
        push.unplaced.retain(|id| line.contains(*id));
        push.not_alive.retain(|id, _| line.contains(*id));
        self.folders.forget_settled(line);
        push.chains.tidy(line);
        let unknown = &push.unknown_links;
        push.restored.retain(|task| unknown.get(task).is_some_and(|links| !links.is_empty()));
        if push.notes.before.is_empty() {
            push.notes.ours.clear();
        }
        let moving: BTreeSet<EditId> = push.notes.moves.iter().map(|note| note.by).collect();
        push.settled_at.retain(|id, _| moving.contains(id));
        push.left.retain(|id, _| moving.contains(id));
        if moving.is_empty() && push.notes.watched.is_empty() && line.pending() == 0 {
            // Only what still moves can move a task away from there.
            push.notes.given.clear();
        }
        if self.now - push.tidied_at < MINUTE {
            return;
        }
        push.tidied_at = self.now;
        let old = self.now - 10 * MINUTE;
        push.looks.retain(|subject, look| {
            // The search for a new task has two steps, and there can be a long time in between.
            // It counts from the first one.
            let is_search = matches!(subject, Subject::Created(edit) if line.contains(*edit));
            is_search || look.at >= old
        });
        // No answer takes that long.
        push.made.retain(|_, at| *at >= old);
    }

    /// Reads that edits wait for, other than tasks and links by id.
    pub(crate) fn want_looks(&mut self, wants: &mut Vec<Want>) {
        let mut is_searching = false;
        for (subject, since) in &self.push.needs {
            match self.push.job_for(*subject, *since) {
                // One search answers for all new folders.
                Some(Job::CreatedFolders) => is_searching = true,
                Some(job) => wants.push(Want { priority: Priority::Write, job }),
                None => {}
            }
        }
        if is_searching {
            self.want_search(wants);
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
        let mut sent = BTreeMap::new();
        for intent in &intents {
            if matches!(intent.edit, Edit::AddComment { .. } | Edit::AddAttachment { .. }) {
                before.insert(intent.id, self.judge_with(&view)?.alike_before(intent)?);
            }
            match (subject(intent), intent.entity) {
                (Some(Subject::Created(_)), _) => _ = sent.insert(intent.id, None),
                (Some(Subject::Task(task)), _) => {
                    sent.insert(intent.id, view.changed_at(task)?);
                }
                (Some(Subject::Folder(folder)), _) => {
                    sent.insert(intent.id, view.folder_changed_at(folder)?);
                }
                _ => {}
            }
            let mut chains = std::mem::take(&mut self.push.chains);
            let note = self.note_move(&view, &mut chains, intent);
            self.push.chains = chains;
            moves.extend(note?);
        }
        for note in &moves {
            self.push.left.insert(note.by, self.now);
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
            notes.sent.extend(sent);
            tx.mark_sending(edits)
        })?;
        Ok(Some(request))
    }

    fn push_refused(&mut self, store: &mut Store, edits: &[Intent], reason: String) -> Result<()> {
        let ids: Vec<EditId> = edits.iter().map(|intent| intent.id).collect();
        self.write(store, |engine, tx| {
            engine.push.notes.sent.retain(|id, _| !ids.contains(id));
            tx.requeue(&ids, None, true)
        })?;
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
        // Without the new place, the task has to keep the old one, so that is what matters.
        let adds = |edit: &Edit| matches!(edit, Edit::AddFolder(..) | Edit::AddParent(..));
        let gets_one = edits.iter().any(|intent| adds(&intent.edit));
        for Intent { id, edit, .. } in edits {
            let id = *id;
            if edits.len() > 1 && !stay_together {
                // Find out which of them it was.
                self.push.alone.insert(id);
            } else if adds(edit) || !gets_one {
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
        (edits, asked): (&[EditId], RequestNo),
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
            Ok(reply) => match self.confirm(store, (flight, asked), &intents, &reply)? {
                true => return Ok(()),
                false => Failure::Unclear(None),
            },
            Err(failure) => failure,
        };
        match failure {
            Failure::NotSent | Failure::SlowDown | Failure::SignIn => {
                // On a slow connection a look counts for longer, but not across a pause.
                for look in self.push.looks.values_mut().filter(|look| look.slow > 0) {
                    (look.at, look.came) = (0, 0);
                }
                self.write(store, |engine, tx| {
                    engine.push.notes.sent.retain(|id, _| !ids.contains(id));
                    tx.requeue(&ids, None, false)
                })
            }
            Failure::Refused(reason) => self.push_refused(store, &intents, reason),
            Failure::Unclear(_) => {
                self.push.lost.extend(ids.iter().map(|id| (*id, self.now)));
                self.write(store, |_, tx| tx.mark_uncertain(&ids))
            }
        }
    }

    /// Wrike said yes, but its answer still has the old value. The answer can be older than the
    /// change, so look again a little later. If it stays like this, the user has to know.
    fn not_taken(
        &mut self,
        tx: &mut Tx<'_>,
        (edit, entity): (EditId, Entity),
        changed: Option<Timestamp>,
    ) -> Result<()> {
        // The answer can already count this as a change.
        if let Some(sent) = self.push.notes.sent.get_mut(&edit) {
            *sent = changed.or(*sent);
        }
        let count = self.push.kept.entry(edit).or_default();
        *count += 1;
        if *count >= MOST_KEPT {
            self.push.kept.remove(&edit);
            self.push.lost.remove(&edit);
            tx.set_aside(&[edit], &Trouble::Rejected(about(entity, KEPT)))
        } else {
            self.push.lost.insert(edit, self.now + 10 * SECOND);
            tx.mark_uncertain(&[edit])
        }
    }

    /// Returns false if the answer does not fit.
    fn confirm(
        &mut self,
        store: &mut Store,
        (flight, asked): (&Flight, RequestNo),
        intents: &[Intent],
        reply: &Reply,
    ) -> Result<bool> {
        let confirmed = match reply {
            Reply::Tasks(page) => page.items.first().map(Confirmed::Task),
            Reply::Folders(page) => page.items.first().map(Confirmed::Folder),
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
                | (Some(Confirmed::Folder(_)), Some(Entity::Folder(_)))
                | (Some(Confirmed::Link(_)), Some(Entity::Link(_)))
                | (Some(Confirmed::Comment(_)), Some(Entity::Comment(_)))
                | (Some(Confirmed::Attachment(_)), Some(Entity::Attachment(_)))
                | (Some(Confirmed::Removed), Some(Entity::Link(_) | Entity::Comment(_)))
        );
        let Some(confirmed) = confirmed.filter(|_| fits) else { return Ok(false) };
        let taken = self.write(store, |engine, tx| {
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
            let changed = match confirmed {
                Confirmed::Task(told) => told.updated_date,
                Confirmed::Folder(told) => told.updated_date,
                _ => None,
            };
            if let Some(changed) = changed.filter(|_| engine.now - flight.at <= JUST_READ) {
                engine.push.ahead = Some(changed.duration_since(engine.wall));
            }
            let mut taken = Vec::new();
            for intent in intents {
                let shown = tx.told_value(intent, &confirmed)?;
                let Intent { slot, expected, wanted, .. } = intent;
                let is_kept = match (wanted, &shown) {
                    (Value::Schedule(wanted), Some(Value::Schedule(shown))) => {
                        // Wrike may have moved the task since the user saw it.
                        let view = tx.view()?;
                        let had = view.current_value(intent.id)?;
                        let calendar = &view.catalog()?.calendar;
                        matches!(had, Value::Schedule(old)
                            if kept_the_old_dates(&old, wanted, shown, calendar))
                    }
                    _ => kept_the_old(*slot, expected, wanted, shown.as_ref()),
                };
                if !creates(&intent.edit) && is_kept {
                    engine.not_taken(tx, (intent.id, intent.entity), changed)?;
                    continue;
                }
                if let (Value::Schedule(wanted), Some(Value::Schedule(shown))) = (wanted, shown)
                    && !same_schedule(wanted, &shown)
                {
                    engine.push.notes.given.insert(intent.id, shown);
                }
                taken.push(intent);
            }
            let ids: Vec<EditId> = taken.iter().map(|intent| intent.id).collect();
            match confirmed {
                Confirmed::Task(told) if ids.is_empty() => _ = tx.apply_task(told, asked)?,
                Confirmed::Folder(told) if ids.is_empty() => {
                    tx.apply_folders(std::slice::from_ref(told), false, asked)?;
                }
                Confirmed::Link(told) if ids.is_empty() => {
                    tx.apply_links(std::slice::from_ref(told), asked)?;
                }
                _ => tx.acknowledge(&ids, &confirmed, Some((asked, engine.wall)))?,
            }
            for intent in &taken {
                engine.has_dates(&tx.view()?, intent, changed)?;
                let mut notes = engine.push.notes.moves.iter_mut();
                if let Some(note) = notes.find(|note| note.by == intent.id) {
                    note.arrived = changed;
                }
            }
            Ok(taken)
        })?;
        for intent in taken {
            self.edit_settled(store, intent)?;
        }
        if let (Confirmed::Task(told), Some(Entity::Task(task))) = (confirmed, entity) {
            self.family.note(told);
            self.note_unknown_links(&store.view(), task, told)?;
            self.saw(Subject::Task(task), flight.at, Found::Stored);
        }
        Ok(true)
    }
}
