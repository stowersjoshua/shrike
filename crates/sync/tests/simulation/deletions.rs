//! The user deletes linked tasks and brings them back, and everything else goes on meanwhile.

use std::collections::BTreeSet;

use api::Id;
use model::{Edit, Link, LinkId, TaskId, UndoToken};
use sim::{Entity, Rng};
use store::{Intent, StoreError};

use crate::record::every_task;
use crate::returning::ends;
use crate::scenario::Scenario;

/// What the user has deleted and may want back.
#[derive(Debug)]
pub struct Deletions {
    rng: Rng,
    /// Undoing one of these brings tasks back.
    deleted: Vec<UndoToken>,
    /// Undoing one of these deletes them again.
    back: Vec<UndoToken>,
    /// Decides what a colleague does with the same tasks, if anything.
    colleague: Option<Rng>,
}

impl Scenario {
    /// Lets the user delete and restore linked tasks as well, with random numbers of their own, so
    /// that all else stays as it is without that.
    pub fn with_deletions(mut self, seed: u64) -> Self {
        let rng = Rng::stream(seed, 6);
        self.deletions =
            Some(Deletions { rng, deleted: Vec::new(), back: Vec::new(), colleague: None });
        self
    }

    /// Lets a colleague restore, delete, link and unlink the tasks that the user deletes.
    pub fn with_meddling(mut self, seed: u64) -> Self {
        self.deletions.as_mut().unwrap().colleague = Some(Rng::stream(seed, 7));
        self
    }

    /// Something with deletions, now and then.
    pub fn act_on_deletions(&mut self) {
        let Some(mut own) = self.deletions.take() else { return };
        match own.rng.below(100) {
            0..12 => self.delete_linked(&mut own),
            12..18 => self.delete_and_undo(&mut own),
            18..34 if !own.deleted.is_empty() => {
                let token = own.deleted.swap_remove(own.rng.below(own.deleted.len()));
                own.back.extend(self.undo_this(token));
            }
            34..38 if !own.back.is_empty() => {
                let token = own.back.swap_remove(own.rng.below(own.back.len()));
                own.deleted.extend(self.undo_this(token));
            }
            _ => {}
        }
        if let Some(rng) = &mut own.colleague
            && rng.chance(0.4)
        {
            self.meddle(rng);
        }
        self.deletions = Some(own);
    }

    /// A colleague does something with a task that the user has deleted lately, or with one that is
    /// or was linked to it.
    fn meddle(&mut self, rng: &mut Rng) {
        let edits = self.run.edits();
        let deleted = edits.iter().rev().filter_map(|edit| match edit.edit {
            Edit::DeleteTask(task) => Some(task),
            _ => None,
        });
        let deleted: Vec<TaskId> = deleted.take(6).collect();
        let Some(task) = rng.pick(&deleted) else { return };
        let Some(id) = self.run.view().remote_id(store::Entity::Task(*task)).unwrap() else {
            return;
        };
        let effects = self.run.sim.log().effects().iter().rev();
        let links = effects.filter(|effect| effect.entity == Entity::Dependency);
        let near: Vec<(Id, Id)> =
            links.filter_map(ends).filter(|(a, b)| *a == id || *b == id).take(6).collect();
        let Some((first, second)) = rng.pick(&near).cloned() else { return };
        let other = if first == id { &second } else { &first };
        let mut there = self.run.sim.world().dependencies();
        there.retain(|link| {
            [&link.predecessor_id, &link.successor_id].into_iter().flatten().any(|end| *end == id)
        });
        let link = rng.pick(&there).map(|link| link.id.clone());
        let mut colleague = self.run.sim.outside();
        // What is refused is no change.
        let _ = match rng.below(10) {
            0..3 => colleague.restore_task(&id),
            3 => colleague.restore_task(other),
            4 => colleague.delete_task(other),
            5 => colleague.delete_task(&id),
            6 | 7 => link.map_or(Ok(()), |link| colleague.unlink(&link)),
            8 => colleague.link(&first, &second).map(|_| ()),
            _ => colleague.link(&second, &first).map(|_| ()),
        };
    }

    /// In the end the user wants most of it back.
    pub fn bring_most_back(&mut self) {
        let Some(mut own) = self.deletions.take() else { return };
        own.rng.shuffle(&mut own.deleted);
        for token in std::mem::take(&mut own.deleted) {
            if own.rng.chance(0.8) {
                self.undo_this(token);
                self.run.pass([0, 0, 1, 3, 60][own.rng.below(5)]);
            }
        }
        self.deletions = Some(own);
    }

    pub fn undo_this(&mut self, token: UndoToken) -> Option<UndoToken> {
        if self.deletions.is_some() && self.moves_deleted(token) {
            return None;
        }
        self.as_user(|own| {
            let now = own.run.now();
            // Most of what else the user does is about things that can be gone by then.
            let can_fail = |own: &Self| !own.is_deletion(token) || own.deletes_what_is_gone(token);
            let mut is_excused = can_fail(own);
            let mut undone = own.run.store().undo(token, now);
            if matches!(undone, Err(StoreError::Io(_))) {
                // The disk was full. The user tries again after a restart.
                own.run.crash();
                is_excused = can_fail(own);
                undone = own.run.store().undo(token, now);
            }
            own.run.step(sync::Input::Tick);
            let undo = match undone {
                Ok((receipt, _)) => receipt.undo,
                Err(_) if is_excused => return None,
                // The user is told that there is no place for the task.
                Err(StoreError::Invalid(why)) if why.contains("was in was deleted") => return None,
                Err(error) => panic!("{token:?} cannot be undone: {error}"),
            };
            own.undone.insert(token.0, undo.0);
            Some(undo)
        })
    }

    /// Whether an action gave dates to a task that is deleted now. Such an edit cannot be undone
    /// before the task is back: nothing happens then, and the task comes back with those dates.
    fn moves_deleted(&self, action: UndoToken) -> bool {
        let view = self.run.view();
        self.run.edits().iter().filter(|edit| edit.action == action.0).any(|edit| {
            matches!(edit.edit, Edit::SetSchedule(task, _) if view.task(task).unwrap().is_none())
        })
    }

    /// Whether what the user did in an action still counts. An undo can be undone as well.
    pub fn counts(&self, action: i64) -> bool {
        self.undone.get(&action).is_none_or(|undo| !self.counts(*undo))
    }

    /// One to three tasks that hang together, in one action or in several.
    fn delete_linked(&mut self, own: &mut Deletions) {
        let mut chosen = self.some_linked(&mut own.rng);
        own.rng.shuffle(&mut chosen);
        chosen.truncate(1 + own.rng.below(3));
        let edits: Vec<Edit> = chosen.into_iter().map(Edit::DeleteTask).collect();
        let actions = if own.rng.chance(0.5) {
            vec![edits]
        } else {
            edits.into_iter().map(|edit| vec![edit]).collect()
        };
        for edits in actions {
            if let Ok(receipt) = self.as_user(|own| own.run.try_submit_all(edits)) {
                own.deleted.push(receipt.undo);
            }
            self.run.pass([0, 0, 1, 2, 30][own.rng.below(5)]);
        }
    }

    /// Nobody does anything in between, so what the user saw before is what they see after it.
    fn delete_and_undo(&mut self, own: &mut Deletions) {
        let Some(task) = self.some_linked(&mut own.rng).first().copied() else { return };
        let before = self.links_in_wrike(task);
        let Ok(receipt) = self.as_user(|own| own.run.try_submit(Edit::DeleteTask(task))) else {
            return;
        };
        self.run.pass([0, 1, 2, 5, 40, 700][own.rng.below(6)]);
        own.back.extend(self.undo_this(receipt.undo));
        let view = self.run.view();
        let Some(detail) = view.detail(task).unwrap() else { return };
        // An old answer can hide a link that was just made, whether its task is deleted or not.
        let in_doubt = view.doubtful_links(&[task]).unwrap();
        for link in before.into_iter().filter(|link| !in_doubt.contains(&link.id)) {
            let is_shown = |task| view.task(task).unwrap().is_some();
            let is_there = detail.links.iter().any(|(there, _)| {
                (there.predecessor, there.successor) == (link.predecessor, link.successor)
            });
            assert!(
                is_there || !is_shown(link.predecessor) || !is_shown(link.successor),
                "{link:?} is not there after the undo: {:#?}",
                self.edits_of_link(link.id)
            );
        }
    }

    /// The links of a task that are on the screen and really there.
    fn links_in_wrike(&self, task: TaskId) -> Vec<Link> {
        let (view, world) = (self.run.view(), self.run.sim.world());
        let there: BTreeSet<Id> = world.dependencies().into_iter().map(|link| link.id).collect();
        let shown = view.detail(task).unwrap().into_iter().flat_map(|detail| detail.links);
        let links = shown.map(|(link, _)| link);
        let is_there = |link: &Link| {
            let id = view.remote_id(store::Entity::Link(link.id)).unwrap();
            id.is_some_and(|id| there.contains(&id))
        };
        links.filter(is_there).collect()
    }

    fn some_linked(&self, rng: &mut Rng) -> Vec<TaskId> {
        let mut tasks: Vec<TaskId> = every_task(&self.run).iter().map(|task| task.id).collect();
        rng.shuffle(&mut tasks);
        // Those with links are more interesting.
        let first = tasks.iter().find(|task| self.linked_with(**task).len() > 1);
        first.map(|task| self.linked_with(*task)).unwrap_or_default()
    }

    /// The edits that the user made with an action, or with the one that it undoes or makes again,
    /// and whether it is one that has to be undone to have them again.
    fn made_first(&self, action: UndoToken) -> (Vec<Intent>, bool) {
        let (mut first, mut is_undo) = (action.0, false);
        while let Some((of, _)) = self.undone.iter().find(|(_, by)| **by == first) {
            (first, is_undo) = (*of, !is_undo);
        }
        let mut edits = self.run.edits();
        edits.retain(|edit| edit.action == first);
        (edits, is_undo)
    }

    /// Whether an action deletes tasks and nothing else, or undoes that.
    fn is_deletion(&self, action: UndoToken) -> bool {
        let (edits, _) = self.made_first(action);
        edits.iter().all(|edit| matches!(edit.edit, Edit::DeleteTask(_)))
    }

    /// Whether undoing an action deletes tasks again of which one is not there any more.
    fn deletes_what_is_gone(&self, action: UndoToken) -> bool {
        let (edits, is_undo) = self.made_first(action);
        let view = self.run.view();
        is_undo
            && edits.iter().any(|edit| {
                matches!(edit.edit, Edit::DeleteTask(task) if view.task(task).unwrap().is_none())
            })
    }

    fn edits_of_link(&self, link: LinkId) -> Vec<Intent> {
        let mut edits = self.run.edits();
        edits.retain(|edit| edit.entity == store::Entity::Link(link));
        edits
    }
}
