//! Which tasks are below which others.
//!
//! When a task is deleted, erased or hidden from us, Wrike does not say what became of its
//! subtasks: they can go with it, move up, or be in no list at all. Nor can the store tell which
//! they are, because it already hides a task that the user deletes. So the engine remembers them
//! and reads each one after its parent is gone.

use std::collections::{BTreeMap, BTreeSet};

use api::{Id, wire};
use model::Scope;
use store::{Entity, StoreError, View};

use crate::Engine;

const FAMILY: &str = "sync-subtasks";

#[derive(Debug, Default)]
pub(crate) struct Family {
    /// The parents of each subtask.
    parents: BTreeMap<Id, Vec<Id>>,
    /// The same as pairs of parent and subtask, to look up the other way.
    pairs: BTreeSet<(Id, Id)>,
    is_changed: bool,
}

impl Family {
    pub fn load(view: &View<'_>) -> Result<Self, StoreError> {
        if let Some(json) = view.feed(FAMILY)? {
            let mut family = Self::default();
            for (subtask, parents) in serde_json::from_str::<BTreeMap<Id, Vec<Id>>>(&json)? {
                family.set(&subtask, parents);
            }
            family.is_changed = false;
            return Ok(family);
        }
        // Data from before this was noted, or none at all.
        let mut family = Self { is_changed: true, ..Self::default() };
        for space in &view.catalog()?.spaces {
            for task in view.tasks(Scope::Folder(*space))?.tasks {
                let mut parents = Vec::new();
                for parent in &task.parents {
                    parents.extend(view.remote_id(Entity::Task(*parent))?);
                }
                if let Some(id) = view.remote_id(Entity::Task(task.id))? {
                    family.set(&id, parents);
                }
            }
        }
        Ok(family)
    }

    /// Takes in what Wrike says about a task.
    pub fn note(&mut self, task: &wire::Task) {
        if let Some(parents) = &task.super_task_ids {
            self.set(&task.id, parents.clone());
        }
    }

    /// The task is gone for good.
    pub fn forget(&mut self, task: &Id) {
        self.set(task, Vec::new());
    }

    fn set(&mut self, task: &Id, parents: Vec<Id>) {
        let known = self.parents.get(task).map(Vec::as_slice).unwrap_or_default();
        if known == parents {
            return;
        }
        for parent in known {
            self.pairs.remove(&(parent.clone(), task.clone()));
        }
        self.pairs.extend(parents.iter().map(|parent| (parent.clone(), task.clone())));
        if parents.is_empty() {
            self.parents.remove(task);
        } else {
            self.parents.insert(task.clone(), parents);
        }
        self.is_changed = true;
    }

    pub fn subtasks(&self, parent: &Id) -> impl Iterator<Item = Id> {
        let pairs = self.pairs.range((parent.clone(), Id::default())..);
        pairs.take_while(move |pair| pair.0 == *parent).map(|pair| pair.1.clone())
    }

    /// What to save, if it is not what was saved last.
    pub fn unsaved(&mut self) -> Result<Option<(&'static str, String)>, StoreError> {
        if !std::mem::take(&mut self.is_changed) {
            return Ok(None);
        }
        Ok(Some((FAMILY, serde_json::to_string(&self.parents)?)))
    }

    pub fn is_unsaved(&self) -> bool {
        self.is_changed
    }
}

impl Engine {
    /// Asks what became of the subtasks of a task that went or came back.
    pub(crate) fn probe_subtasks(&mut self, parent: &Id) {
        self.marks.probe.extend(self.family.subtasks(parent));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> Vec<Id> {
        ids.iter().map(|id| Id::from(*id)).collect()
    }

    #[test]
    fn subtasks_follow_what_was_told_last() {
        let mut family = Family::default();
        let subtasks = |family: &Family, id: &str| family.subtasks(&id.into()).collect::<Vec<_>>();
        family.set(&"c".into(), ids(&["a", "b"]));
        family.set(&"d".into(), ids(&["a"]));
        assert_eq!(subtasks(&family, "a"), ids(&["c", "d"]));
        family.set(&"c".into(), ids(&["b"]));
        assert_eq!(subtasks(&family, "a"), ids(&["d"]));
        family.forget(&"c".into());
        assert_eq!(subtasks(&family, "b"), []);
    }
}
