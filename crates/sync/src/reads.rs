//! Reading tasks and links by id.
//!
//! One id that no longer exists makes Wrike refuse the whole list, and one that Wrike stumbles over
//! makes it fail. So such a batch is split until the culprit stands alone. From then on it is
//! asked for alone, with longer and longer waits, and holds up nothing else.

use std::collections::{BTreeMap, BTreeSet};

use api::request::{MAX_IDS_PER_READ, TaskField};
use api::wire;
use api::{Id, Request};
use model::{LinkId, TaskId};
use store::{Applied, Entity, RequestNo, Store, View};

use crate::answers::Failure;
use crate::job::{Flight, Found, Job, Subject, Want, What};
use crate::rng::backoff;
use crate::take::From;
use crate::{Engine, HOUR, MINUTE, Ms, Priority, Result, SECOND, Setback};

/// A little longer than the store insists on between two looks at a missing task.
const SECOND_LOOK: Ms = 10 * MINUTE + 2 * SECOND;

#[derive(Debug, Default)]
pub(crate) struct Reads {
    /// Tasks that could not be read once, and when to look again.
    pub suspects: BTreeMap<TaskId, Ms>,
    /// Parts of refused batches, and batches to try again.
    tasks: Vec<(Priority, Vec<Id>)>,
    links: Vec<(Priority, Vec<Id>)>,
    /// Links to read again, because Wrike does not report their changes.
    pub known_links: BTreeSet<Id>,
    /// Links that an edit asks about.
    asked_links: BTreeMap<Id, LinkId>,
    /// Tasks of the current answer that the store could not use.
    useless: BTreeSet<TaskId>,
    /// Ids that are not read again before this time, except for an edit.
    rest: BTreeMap<Id, Ms>,
    /// Ids that Wrike did not answer about even alone.
    pub bad: BTreeMap<Id, Setback>,
}

impl Reads {
    /// Whether an answer about this id is not to be expected soon.
    pub fn is_bad(&self, id: &Id) -> bool {
        self.bad.get(id).is_some_and(|setback| setback.count >= 3)
    }

    /// Whether reading this id was tried lately and will not work now either.
    pub fn gave_up(&self, id: &Id, now: Ms) -> bool {
        self.rest.get(id).is_some_and(|until| *until > now)
    }

    /// Notes what became of an answer by id. One that could not be used is asked for again.
    pub fn was_read(&mut self, remote: &Id, id: TaskId, applied: Applied, now: Ms) {
        match applied {
            Applied::Stored => _ = self.rest.remove(remote),
            Applied::Older => _ = self.rest.insert(remote.clone(), now + 10 * MINUTE),
            Applied::Refetch => _ = self.useless.insert(id),
        }
    }
}

/// Puts ids in batches that Wrike accepts.
fn batches(ids: BTreeSet<Id>) -> Vec<Vec<Id>> {
    let ids: Vec<Id> = ids.into_iter().collect();
    ids.chunks(MAX_IDS_PER_READ).map(<[Id]>::to_vec).collect()
}

/// What to ask for next.
#[derive(Default)]
struct Batches {
    /// Ids that are on their way or in a batch already, or that have to wait.
    taken: BTreeSet<Id>,
    batches: Vec<(Priority, Vec<Id>)>,
}

fn halves(ids: Vec<Id>) -> [Vec<Id>; 2] {
    let (left, right) = ids.split_at(ids.len() / 2);
    [left.to_vec(), right.to_vec()]
}

pub(crate) fn tasks_request(ids: &[Id]) -> Request {
    let fields =
        vec![TaskField::AttachmentCount, TaskField::Recurrent, TaskField::CustomItemTypeId];
    Request::GetTasks { ids: ids.to_vec(), fields }
}

impl Engine {
    pub(crate) fn start_reads(&mut self, store: &mut Store) -> Result<()> {
        for (task, _, since) in store.view().suspects()? {
            self.reads.suspects.insert(task, self.ms_of(since) + SECOND_LOOK);
        }
        Ok(())
    }

    pub(crate) fn want_reads(&mut self, store: &Store, wants: &mut Vec<Want>) -> Result<()> {
        self.want_tasks(store, wants)?;
        self.want_links(store, wants)
    }

    fn want_tasks(&mut self, store: &Store, wants: &mut Vec<Want>) -> Result<()> {
        let view = store.view();
        let mut next = Batches::default();
        for flight in self.flights.values() {
            if let Job::Tasks(ids) = &flight.job {
                next.taken.extend(ids.iter().cloned());
            }
        }
        for (priority, ids) in &self.reads.tasks {
            next.taken.extend(ids.iter().cloned());
            next.batches.push((*priority, ids.clone()));
        }

        let now = self.now;
        let mut resting = Vec::new();
        for (task, at) in &self.reads.suspects {
            if *at > now {
                resting.push(*at);
                // Until then the answer would be the same.
                next.taken.extend(view.remote_id(Entity::Task(*task))?);
            }
        }
        for at in resting {
            self.wake_at(at);
        }

        let mut urgent = Vec::new();
        for subject in self.push.needs.keys() {
            if let Subject::Task(task) = subject {
                urgent.extend(self.push.line.remote(&view, Entity::Task(*task))?);
            }
        }
        let mut visible = Vec::new();
        if let Some(task) = self.task
            && self.is_due(What::OpenTask)
        {
            visible.extend(view.remote_id(Entity::Task(task))?);
        }
        let mut normal: Vec<Id> = self.marks.probe.iter().cloned().collect();
        normal.extend(view.to_refetch()?.into_iter().map(|(_, id)| id));
        for (task, at) in &self.reads.suspects {
            if *at <= now {
                normal.extend(view.remote_id(Entity::Task(*task))?);
            }
        }
        for (priority, ids) in
            [(Priority::Write, urgent), (Priority::Visible, visible), (Priority::Normal, normal)]
        {
            let mut batch = Vec::new();
            for id in ids {
                let rest = self.reads.rest.get(&id).copied().filter(|at| *at > now);
                if let Some(until) = rest.filter(|_| priority != Priority::Write) {
                    self.wake_at(until);
                } else {
                    batch.push(id);
                }
            }
            self.add_batches(&mut next, priority, batch);
        }
        let jobs = next.batches.into_iter();
        wants.extend(jobs.map(|(priority, ids)| Want { priority, job: Job::Tasks(ids) }));
        Ok(())
    }

    /// Puts ids into batches. Those that failed before get a request of their own.
    fn add_batches(&mut self, next: &mut Batches, priority: Priority, ids: Vec<Id>) {
        let mut batch = BTreeSet::new();
        for id in ids {
            let not_before = self.reads.bad.get(&id).map(|setback| setback.not_before);
            if let Some(at) = not_before.filter(|at| *at > self.now) {
                self.wake_at(at);
            } else if next.taken.insert(id.clone()) {
                if not_before.is_some() {
                    next.batches.push((priority, vec![id]));
                } else {
                    batch.insert(id);
                }
            }
        }
        next.batches.extend(batches(batch).into_iter().map(|ids| (priority, ids)));
    }

    fn want_links(&mut self, store: &Store, wants: &mut Vec<Want>) -> Result<()> {
        let view = store.view();
        let mut next = Batches::default();
        for flight in self.flights.values() {
            if let Job::Links(ids) = &flight.job {
                next.taken.extend(ids.iter().cloned());
            }
        }
        for (priority, ids) in &self.reads.links {
            next.taken.extend(ids.iter().cloned());
            next.batches.push((*priority, ids.clone()));
        }
        let mut urgent = Vec::new();
        self.reads.asked_links.clear();
        urgent.extend(self.push.needed_links.iter().cloned());
        for subject in self.push.needs.keys() {
            if let Subject::Link(link) = subject
                && let Some(id) = self.push.line.remote(&view, Entity::Link(*link))?
            {
                self.reads.asked_links.insert(id.clone(), *link);
                urgent.push(id);
            }
        }
        let known = self.reads.known_links.iter().cloned().collect();
        let mut unknown = view.links_to_fetch()?;
        unknown.retain(|id| !self.reads.gave_up(id, self.now));
        self.add_batches(&mut next, Priority::Write, urgent);
        self.add_batches(&mut next, Priority::Normal, unknown);
        self.add_batches(&mut next, Priority::Background, known);
        let jobs = next.batches.into_iter();
        wants.extend(jobs.map(|(priority, ids)| Want { priority, job: Job::Links(ids) }));
        Ok(())
    }

    /// Called when a batch leaves, so that it does not leave twice.
    pub(crate) fn batch_leaves(&mut self, job: &Job) {
        match job {
            Job::Tasks(ids) => self.reads.tasks.retain(|(_, waiting)| waiting != ids),
            Job::Links(ids) => self.reads.links.retain(|(_, waiting)| waiting != ids),
            _ => {}
        }
    }

    pub(crate) fn tasks_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        ids: &[Id],
        asked: RequestNo,
        answer: Result<Vec<wire::Task>, Failure>,
    ) -> Result<()> {
        let tasks = match answer {
            Ok(tasks) => tasks,
            Err(Failure::Refused(_)) if ids.len() == 1 => {
                return self.task_missing(store, &ids[0], flight.at);
            }
            Err(failure) => {
                let batch = self.next_batches(flight, ids, &failure);
                self.reads.tasks.extend(batch);
                return Ok(());
            }
        };
        self.reads.useless.clear();
        for id in ids {
            self.reads.bad.remove(id);
        }
        self.write(store, |engine, tx| {
            for task in &tasks {
                engine.marks.probe.remove(&task.id);
            }
            engine.take_tasks(tx, &tasks, asked, From::ById)
        })?;
        let view = store.view();
        for task in &tasks {
            if let Some(id) = view.task_by_remote(&task.id)? {
                if !self.reads.useless.contains(&id) {
                    self.note_unknown_links(&view, id, task)?;
                    self.saw(Subject::Task(id), flight.at, Found::Stored);
                }
                if self.task == Some(id) {
                    self.finish(What::OpenTask);
                }
            }
        }
        // Not documented: an answer that leaves out some ids. Alone, each of them gets a clear one.
        let mut silent: Vec<Id> = ids.to_vec();
        silent.retain(|id| tasks.iter().all(|task| task.id != *id));
        if ids.len() == 1 && !silent.is_empty() {
            return self.task_missing(store, &ids[0], flight.at);
        }
        self.reads.tasks.extend(silent.into_iter().map(|id| (flight.priority, vec![id])));
        Ok(())
    }

    /// What to ask instead of a batch that got no answer.
    fn next_batches(
        &mut self,
        flight: &Flight,
        ids: &[Id],
        failure: &Failure,
    ) -> Vec<(Priority, Vec<Id>)> {
        let message = match failure {
            Failure::Refused(_) => None,
            Failure::Unclear(message) => message.clone(),
            Failure::NotSent | Failure::SlowDown | Failure::SignIn => {
                return vec![(flight.priority, ids.to_vec())];
            }
        };
        if let [id] = ids {
            // Whoever wants to know asks again after a while.
            let setback = self.reads.bad.entry(id.clone()).or_default();
            let wait = backoff(&mut self.rng, setback.count + 1, 2 * SECOND, 5 * MINUTE);
            setback.again(self.now, self.network.well_at, wait, message.clone());
            if self.is_wrike_ill() {
                self.set_back(&flight.job, message);
            }
            return Vec::new();
        }
        if matches!(failure, Failure::Unclear(_)) && self.is_wrike_ill() {
            // More requests would not help. But perhaps it is one of these after all.
            self.set_back(&flight.job, message);
            if self.troubles.get(&flight.job.key()).is_none_or(|trouble| trouble.count <= 3) {
                return vec![(flight.priority, ids.to_vec())];
            }
        }
        halves(ids.to_vec()).into_iter().map(|ids| (flight.priority, ids)).collect()
    }

    /// Wrike does not show us a task any more. It may only seem so, so a task that we have is
    /// removed only when this happens again later.
    fn task_missing(&mut self, store: &mut Store, remote: &Id, asked: Ms) -> Result<()> {
        self.reads.bad.remove(remote);
        let view = store.view();
        let known = view.task_by_remote(remote)?;
        let is_here = match known {
            Some(id) => view.server_task(id)?.is_some() || self.reads.suspects.contains_key(&id),
            None => false,
        };
        let (Some(id), true) = (known, is_here) else {
            self.marks.probe.remove(remote);
            self.reads.rest.insert(remote.clone(), self.now + HOUR);
            if let Some(id) = known {
                self.saw(Subject::Task(id), asked, Found::Gone);
            }
            return Ok(());
        };
        let wall = self.wall;
        let is_gone = self.write(store, |engine, tx| {
            engine.marks.probe.remove(remote);
            engine.probe_subtasks(remote);
            let is_gone = tx.report_missing(id, wall)?;
            if is_gone {
                engine.marks.loose.remove(remote);
                engine.family.forget(remote);
            }
            Ok(is_gone)
        })?;
        if is_gone {
            self.reads.suspects.remove(&id);
            self.saw(Subject::Task(id), asked, Found::Gone);
        } else {
            self.reads.suspects.insert(id, self.now + SECOND_LOOK);
        }
        Ok(())
    }

    pub(crate) fn links_answered(
        &mut self,
        store: &mut Store,
        flight: &Flight,
        ids: &[Id],
        asked: RequestNo,
        answer: Result<Vec<wire::Dependency>, Failure>,
    ) -> Result<()> {
        let (links, gone) = match answer {
            Ok(links) => {
                let mut silent = ids.to_vec();
                silent.retain(|id| links.iter().all(|link| link.id != *id));
                (links, silent)
            }
            Err(Failure::Refused(_)) if ids.len() == 1 => (Vec::new(), ids.to_vec()),
            Err(failure) => {
                let batch = self.next_batches(flight, ids, &failure);
                self.reads.links.extend(batch);
                return Ok(());
            }
        };
        self.write(store, |_, tx| {
            tx.apply_links(&links, asked)?;
            if ids.len() == 1 { tx.links_gone(&gone, asked) } else { Ok(()) }
        })?;
        for id in ids {
            self.reads.bad.remove(id);
            self.reads.known_links.remove(id);
            for unknown in self.push.unknown_links.values_mut() {
                unknown.remove(id);
            }
            // A link whose other end we cannot see stays unknown.
            self.reads.rest.insert(id.clone(), self.now + 10 * MINUTE);
        }
        for link in &links {
            if let Some(id) = self.reads.asked_links.get(&link.id).copied() {
                self.saw(Subject::Link(id), flight.at, Found::Stored);
            }
        }
        if ids.len() > 1 {
            self.reads.links.extend(gone.into_iter().map(|id| (flight.priority, vec![id])));
        } else if let Some(id) = gone.first().and_then(|id| self.reads.asked_links.get(id)).copied()
        {
            self.saw(Subject::Link(id), flight.at, Found::Gone);
        }
        Ok(())
    }

    /// Notes which links of a task nobody has read yet.
    pub(crate) fn note_unknown_links(
        &mut self,
        view: &View<'_>,
        task: TaskId,
        told: &wire::Task,
    ) -> Result<()> {
        let Some(links) = &told.dependency_ids else { return Ok(()) };
        let mut unknown = BTreeSet::new();
        for link in links {
            if view.is_link_to_fetch(link)? && !self.reads.gave_up(link, self.now) {
                unknown.insert(link.clone());
            }
        }
        if unknown.is_empty() {
            self.push.unknown_links.remove(&task);
        } else {
            self.push.unknown_links.insert(task, unknown);
        }
        Ok(())
    }

    /// Counts anew how often something could not be read.
    pub(crate) fn hope_again(&mut self, store: &Store, subject: Subject) -> Result<()> {
        let entity = match subject {
            Subject::Task(task) => Entity::Task(task),
            Subject::Link(link) => Entity::Link(link),
            _ => {
                // To delete a folder, both have to be known.
                let inside = match subject {
                    Subject::Folder(folder) => Some(Subject::Inside(folder)),
                    _ => None,
                };
                for subject in std::iter::once(subject).chain(inside) {
                    if let Some(job) = self.push.job_for(subject, 0) {
                        self.troubles.remove(&job);
                    }
                }
                return Ok(());
            }
        };
        if let Some(id) = self.push.line.remote(&store.view(), entity)? {
            self.reads.bad.remove(&id);
        }
        Ok(())
    }

    /// Forgets old notes about ids.
    pub(crate) fn tidy_reads(&mut self) {
        let now = self.now;
        self.reads.rest.retain(|_, until| *until > now);
    }
}
