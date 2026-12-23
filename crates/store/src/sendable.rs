//! Which edits can leave now.

use std::collections::HashSet;

use jiff::Timestamp;
use model::{Edit, TaskId};

use crate::error::Result;
use crate::intent::{Entity, Entry, Intent, IntentState, entries};
use crate::view::View;

impl View<'_> {
    /// Edits that can be sent now, oldest first. Several edits of one task can share a request.
    ///
    /// An edit is held back while something it names has no id in Wrike yet or is still to be
    /// restored, while another edit of the same thing is on its way, while an earlier one waits,
    /// or while its time has not come. Deleting a task comes after everything that was done to it.
    /// A new task also waits for an earlier one that it was put next to, but only while that one
    /// is on its way: a place is not worth holding back what was typed.
    ///
    /// Many tasks can go into one folder, so edits that only name a folder do not wait for each
    /// other. But a folder is deleted only after everything that has to do with it, because that
    /// can be what takes something out of it.
    pub fn sendable(&self, now: Timestamp) -> Result<Vec<Intent>> {
        let mut waiting: Vec<(Entry, Vec<Entity>)> = Vec::new();
        for entry in entries(self.conn, "WHERE o.state <= 4", [])? {
            let named = self.names(&entry)?;
            waiting.push((entry, named));
        }
        let holds = |entry: &Entry, named: &[Entity]| -> Vec<Entity> {
            let is_place = |name: &Entity| matches!(name, Entity::Folder(_));
            let own = entry.entity;
            named.iter().copied().filter(|name| *name == own || !is_place(name)).collect()
        };
        // An older edit can wait behind a newer one that is on its way, if the user decided to
        // send it after all.
        let mut busy: HashSet<Entity> = HashSet::new();
        let mut restored: HashSet<Entity> = HashSet::new();
        for (entry, named) in &waiting {
            if entry.state.is_live() && entry.state != IntentState::Queued {
                busy.extend(holds(entry, named));
            } else if entry.state.is_live()
                && matches!(entry.edit, Edit::RestoreTask(_) | Edit::RestoreFolder(_))
            {
                restored.insert(entry.entity);
            }
        }
        // Creates that only go on after a decision of the user.
        let mut stuck: HashSet<Entity> = HashSet::new();
        // New tasks that will soon have an id.
        let mut coming: HashSet<TaskId> = HashSet::new();
        // Folders that earlier edits have to do with.
        let mut in_use: HashSet<Entity> = HashSet::new();
        let mut ready = Vec::new();
        let mut used: HashSet<Entity> = HashSet::new();
        for (entry, named) in waiting {
            let own = entry.entity;
            let mut unplaced = false;
            if let Edit::CreateTask(new) = &entry.edit {
                unplaced = new.place.is_some_and(|(anchor, _)| coming.contains(&anchor));
                if let (Entity::Task(task), true) = (entry.entity, entry.state.is_live()) {
                    coming.insert(task);
                }
            }
            let is_early = matches!(entry.edit, Edit::DeleteFolder(_)) && in_use.contains(&own);
            if entry.state.is_live() {
                in_use.extend(named.iter().filter(|name| matches!(name, Entity::Folder(_))));
            }
            if entry.state != IntentState::Queued {
                if entry.state.needs_attention() && entry.creates() {
                    stuck.insert(own);
                }
                continue;
            }
            let restores = matches!(entry.edit, Edit::RestoreTask(_) | Edit::RestoreFolder(_));
            let mut others = named.iter().filter(|name| !(restores && **name == own));
            if others.any(|item| restored.contains(item)) {
                continue;
            }
            let not_yet = unplaced || entry.next_at.is_some_and(|at| at > now);
            let too_early =
                is_early || matches!(entry.edit, Edit::DeleteTask(_)) && used.contains(&own);
            if not_yet || too_early || named.iter().any(|item| busy.contains(item)) {
                busy.extend(holds(&entry, &named));
                continue;
            }
            let mut nameless = false;
            for item in named.iter().filter(|item| !(entry.creates() && **item == own)) {
                nameless |= self.remote_id(*item)?.is_none();
            }
            if nameless {
                // It waits for a create. Other edits of the tasks it names need not wait for it,
                // and if that create needs the user, neither do later ones of the same task.
                if !named.iter().any(|item| stuck.contains(item)) {
                    busy.insert(own);
                } else if entry.creates() {
                    stuck.insert(own);
                    coming.retain(|task| Entity::Task(*task) != entry.entity);
                }
                continue;
            }
            used.extend(named);
            ready.push(entry);
        }
        self.intents(ready)
    }
}
