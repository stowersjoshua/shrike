//! The tasks and links behind a Gantt, indexed for quick lookup.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use model::{Catalog, Link, LinkId, StatusGroup, Task, TaskId, TaskPatch, TaskSet, WorkCalendar};

use crate::graph::Graph;

/// A [`TaskSet`] that can be patched in place.
#[derive(Clone, Debug)]
pub struct Plan {
    catalog: Arc<Catalog>,
    generation: u64,
    tasks: Vec<Task>,
    index: HashMap<TaskId, u32>,
    links: Vec<Link>,
    pub(crate) graph: Graph,
    /// Generation of the last patch per task, so a late answer cannot undo a newer one.
    patched: HashMap<TaskId, u64>,
}

impl Plan {
    pub fn new(set: TaskSet, catalog: Arc<Catalog>) -> Self {
        let mut plan = Self {
            catalog,
            generation: set.generation,
            tasks: Vec::with_capacity(set.tasks.len()),
            index: HashMap::with_capacity(set.tasks.len()),
            links: Vec::with_capacity(set.links.len()),
            graph: Graph::default(),
            patched: HashMap::new(),
        };
        for task in set.tasks {
            plan.put(task);
        }
        plan.links = set.links;
        plan.index_links();
        plan
    }

    /// Call after the reference data changed.
    pub fn set_catalog(&mut self, catalog: Arc<Catalog>) {
        self.catalog = catalog;
    }

    /// Brings the plan up to date. Patches may arrive in any order.
    pub fn apply(&mut self, patch: TaskPatch) {
        let generation = patch.generation;
        if generation < self.generation {
            // Asked for before the whole set was loaded.
            return;
        }
        let requested: HashSet<TaskId> =
            patch.present.iter().map(|t| t.id).chain(patch.absent.iter().copied()).collect();
        let newer: HashSet<TaskId> =
            self.patched.iter().filter(|(_, g)| **g > generation).map(|(id, _)| *id).collect();
        let touches = |l: &Link, set: &HashSet<TaskId>| {
            set.contains(&l.predecessor) || set.contains(&l.successor)
        };

        for task in patch.present {
            if !newer.contains(&task.id) {
                self.patched.insert(task.id, generation);
                self.put(task);
            }
        }
        for id in patch.absent {
            if !newer.contains(&id) {
                self.patched.insert(id, generation);
                self.remove(id);
            }
        }
        self.links.retain(|l| !touches(l, &requested) || touches(l, &newer));
        self.links.extend(patch.links.into_iter().filter(|l| !touches(l, &newer)));
        self.index_links();
    }

    fn put(&mut self, task: Task) {
        match self.index.get(&task.id) {
            Some(&at) => self.tasks[at as usize] = task,
            None => {
                self.index.insert(task.id, self.tasks.len() as u32);
                self.tasks.push(task);
            }
        }
    }

    fn remove(&mut self, id: TaskId) {
        if let Some(at) = self.index.remove(&id) {
            self.tasks.swap_remove(at as usize);
            if let Some(moved) = self.tasks.get(at as usize) {
                self.index.insert(moved.id, at);
            }
        }
    }

    fn index_links(&mut self) {
        let mut seen = HashSet::with_capacity(self.links.len());
        self.links.retain(|l| seen.insert(l.id));
        let ends = self.links.iter().map(|l| {
            let ends = (self.position(l.predecessor)?, self.position(l.successor)?);
            (ends.0 != ends.1).then_some(ends)
        });
        self.graph = Graph::new(self.tasks.len(), ends.collect());
    }

    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    pub fn calendar(&self) -> &WorkCalendar {
        &self.catalog.calendar
    }

    /// In no particular order.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// In no particular order.
    pub fn links(&self) -> &[Link] {
        &self.links
    }

    pub fn task(&self, id: TaskId) -> Option<&Task> {
        self.position(id).map(|at| self.at(at))
    }

    pub fn link(&self, id: LinkId) -> Option<&Link> {
        self.links.iter().find(|l| l.id == id)
    }

    pub(crate) fn position(&self, id: TaskId) -> Option<u32> {
        self.index.get(&id).copied()
    }

    pub(crate) fn at(&self, position: u32) -> &Task {
        &self.tasks[position as usize]
    }

    pub(crate) fn group(&self, task: &Task) -> StatusGroup {
        self.catalog.status_group(task.status)
    }

    pub(crate) fn is_active(&self, position: u32) -> bool {
        self.group(self.at(position)) == StatusGroup::Active
    }
}
