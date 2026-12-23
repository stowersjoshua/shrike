//! Changes of folders.

use std::collections::HashSet;

use api::request::{FolderChange, NewFolder};
use api::wire::{self, ItemScope};
use api::{ErrorCode, Id, Page, Reply};

use super::{Outcome, Writer};
use crate::log::Entity;
use crate::world::{Kind, TaskRow, add, invalid, not_allowed, refuse};

/// What a client can ask for.
impl Writer<'_> {
    pub(super) fn create_folder_for(&mut self, parent: &Id, new: &NewFolder) -> Outcome<Reply> {
        self.check_folder(parent, true)?;
        if new.title.trim().is_empty() {
            return Err(refuse(400, ErrorCode::ParameterRequired, "Parameter 'title' is required"));
        }
        self.check_metadata(&new.metadata)?;
        let id = self.create_folder(parent, &new.title, false)?;
        self.edit_folder(&id, false, |row| {
            for entry in &new.metadata {
                row.metadata.retain(|known| known.key != entry.key);
                if entry.value.is_some() {
                    let (key, value) = (entry.key.clone(), entry.value.clone());
                    row.metadata.push(wire::Metadata { key, value });
                }
            }
        });
        Ok(self.changed_folder(&id))
    }

    pub(super) fn update_folder(&mut self, id: &Id, change: &FolderChange) -> Outcome<Reply> {
        let is_deleted = self.changeable_folder(id)?;
        let restore = change.restore == Some(true);
        if is_deleted && !restore {
            return Err(not_allowed("The folder is in the Recycle Bin"));
        }
        if change.title.as_ref().is_some_and(|title| title.trim().is_empty()) {
            return Err(refuse(400, ErrorCode::ParameterRequired, "Parameter 'title' is required"));
        }
        if is_deleted {
            self.restore_folder(id)?;
        }
        match &change.title {
            Some(title) => self.rename_folder(id, title)?,
            None => self.edit_folder(id, self.quirks.unchanged_write_bumps, |_| {}),
        }
        Ok(self.changed_folder(id))
    }

    pub(super) fn delete_folder_for(&mut self, id: &Id) -> Outcome<Reply> {
        let is_deleted = self.changeable_folder(id)?;
        if !is_deleted {
            self.delete_folder(id)?;
        } else if self.quirks.second_delete_refused {
            return Err(not_allowed("The folder is in the Recycle Bin"));
        }
        Ok(self.changed_folder(id))
    }

    /// Checks that a client may change a folder, and tells whether it is in the recycle bin.
    fn changeable_folder(&self, id: &Id) -> Outcome<bool> {
        self.check(Kind::Folder, id)?;
        let row = self.world.folders.get(id).filter(|row| !row.is_space);
        match row.map(|row| &row.scope) {
            Some(ItemScope::RbFolder) => {
                self.allow(self.world.folder_access(id), Kind::Folder).map(|()| true)
            }
            Some(_) => self.check_folder(id, false).map(|()| false),
            None => Err(invalid("A space cannot be changed here")),
        }
    }

    /// The answer to a change: the full folder.
    fn changed_folder(&self, id: &Id) -> Reply {
        let row = self.world.folders.get(id);
        Reply::Folders(Page::whole(
            row.map(|row| self.world.full_folder(row, &[])).into_iter().collect(),
        ))
    }
}

/// What other users can do as well.
impl Writer<'_> {
    pub fn edit_folder(
        &mut self,
        id: &Id,
        bump: bool,
        change: impl FnOnce(&mut crate::world::FolderRow),
    ) {
        self.touch(Entity::Folder, id);
        let now = self.now;
        if let Some(row) = self.world.folders.get_mut(id) {
            change(row);
            if bump {
                row.updated = now;
            }
        }
    }

    pub fn create_folder(&mut self, parent: &Id, title: &str, is_project: bool) -> Outcome<Id> {
        self.check_folder(parent, true)?;
        let now = self.now;
        let mut row = self.world.new_folder(&plain(title), std::slice::from_ref(parent), now);
        if is_project {
            row.project = Some(wire::Project {
                author_id: Some(self.actor.clone()),
                owner_ids: Some(vec![self.actor.clone()]),
                status: Some(wire::ProjectStatus::Green),
                created_date: Some(now),
                ..Default::default()
            });
        }
        let id = row.id.clone();
        self.touch(Entity::Folder, &id);
        self.touch(Entity::Folder, parent);
        self.world.add_folder(row);
        Ok(id)
    }

    pub fn rename_folder(&mut self, id: &Id, title: &str) -> Outcome {
        self.check_folder(id, false)?;
        let title = plain(title);
        self.edit_folder(id, true, |row| row.title.clone_from(&title));
        if let Some(space) = self.world.spaces.get_mut(id) {
            space.title = Some(title);
        }
        Ok(())
    }

    pub fn move_folder(&mut self, id: &Id, to: &Id) -> Outcome {
        self.check_folder(id, false)?;
        self.check_folder(to, true)?;
        if self.folders_below(id).contains(to) {
            return Err(invalid("A folder cannot be in itself"));
        }
        self.set_parents(id, vec![to.clone()]);
        self.edit_folder(id, true, |_| {});
        if self.quirks.folder_move_bumps_tasks {
            let folders = self.folders_below(id);
            let inside = |row: &&TaskRow| row.parents.iter().any(|id| folders.contains(id));
            let tasks: Vec<Id> =
                self.world.tasks.iter().filter(inside).map(|row| row.id.clone()).collect();
            for task in &tasks {
                self.edit(task, true, |_| {});
            }
        }
        Ok(())
    }

    /// The folder and everything below it.
    fn folders_below(&self, id: &Id) -> Vec<Id> {
        let mut found = vec![id.clone()];
        let mut next = 0;
        while let Some(row) = found.get(next).map(|id| self.world.folders.get(id)) {
            next += 1;
            for child in row.into_iter().flat_map(|row| &row.children) {
                add(&mut found, child);
            }
        }
        found
    }

    fn set_parents(&mut self, id: &Id, parents: Vec<Id>) {
        let old = self.world.folders.get(id).map(|row| row.parents.clone()).unwrap_or_default();
        for parent in old.iter().filter(|id| !parents.contains(id)) {
            self.edit_folder(parent, false, |row| row.children.retain(|child| child != id));
        }
        for parent in parents.iter().filter(|id| !old.contains(id)) {
            self.edit_folder(parent, false, |row| add(&mut row.children, id));
        }
        self.edit_folder(id, false, |row| row.parents = parents);
    }

    /// Moves a folder to the recycle bin with everything in it that has no other parent.
    pub fn delete_folder(&mut self, top: &Id) -> Outcome {
        self.check_folder(top, false)?;
        let mut folders = vec![top.clone()];
        let mut next = 0;
        while let Some(id) = folders.get(next).cloned() {
            next += 1;
            let children = self.world.folders.get(&id).map(|row| row.children.clone());
            for child in children.unwrap_or_default() {
                let row = self.world.folders.get(&child);
                if row.is_some_and(|row| row.parents.iter().all(|id| folders.contains(id))) {
                    add(&mut folders, &child);
                }
            }
        }
        let inside: HashSet<&Id> = folders.iter().collect();
        let mut going: Vec<Id> = Vec::new();
        let mut set: HashSet<Id> = HashSet::new();
        loop {
            // Another round, because a parent task can come after its subtask.
            let before = going.len();
            for row in self.world.tasks.iter().filter(|row| row.bin.is_none()) {
                // The root folder is no home for a subtask, even if it is listed there.
                let is_home = |id: &Id| {
                    !inside.contains(id) && (row.supers.is_empty() || *id != self.world.root)
                };
                let has_home = row.parents.iter().any(is_home)
                    || row.supers.iter().any(|id| !set.contains(id));
                if !has_home && set.insert(row.id.clone()) {
                    going.push(row.id.clone());
                }
            }
            if going.len() == before {
                break;
            }
        }
        let staying: Vec<Id> = self
            .world
            .tasks
            .iter()
            .filter(|row| row.bin.is_none() && !set.contains(&row.id))
            .filter(|row| row.parents.iter().any(|id| inside.contains(id)))
            .map(|row| row.id.clone())
            .collect();
        for id in &staying {
            self.edit(id, false, |row| row.parents.retain(|id| !inside.contains(id)));
        }
        self.bin_these(&going, |_| false);
        for id in &folders {
            let children = self.world.folders.get(id).map(|row| row.children.clone());
            for child in children.unwrap_or_default() {
                if !inside.contains(&child) {
                    let row = self.world.folders.get(&child);
                    let parents = row.map(|row| row.parents.clone()).unwrap_or_default();
                    self.set_parents(&child, parents.into_iter().filter(|p| p != id).collect());
                }
            }
            let bump = id == top || self.quirks.delete_bumps_descendants;
            self.edit_folder(id, bump, |row| {
                row.scope = ItemScope::RbFolder;
                row.old_parents.clone_from(&row.parents);
            });
        }
        self.set_parents(top, vec![self.world.bin.clone()]);
        Ok(())
    }

    /// Brings back a folder that was deleted itself, not with its parent, and what went with it.
    pub fn restore_folder(&mut self, top: &Id) -> Outcome {
        self.check(Kind::Folder, top)?;
        let bin = self.world.bin.clone();
        let row = self.world.folders.get(top);
        let Some(row) = row.filter(|row| row.parents.contains(&bin)) else {
            return Err(invalid("The folder is not in the Recycle Bin"));
        };
        let mut parents = row.old_parents.clone();
        parents.retain(|id| self.is_live_folder(id));
        if parents.is_empty() {
            parents.push(self.world.root.clone());
        }
        self.set_parents(top, parents);
        let folders = self.folders_below(top);
        for id in &folders {
            let bump = id == top || self.quirks.delete_bumps_descendants;
            self.edit_folder(id, bump, |row| {
                row.scope = ItemScope::WsFolder;
                row.old_parents.clear();
            });
        }
        // Also tasks that were deleted on their own, before the folder. Those are in the bin itself.
        let inside = |row: &&TaskRow| {
            let Some(old) = &row.bin else { return false };
            row.parents.iter().chain(&old.parents).any(|id| folders.contains(id))
        };
        let tasks: Vec<Id> =
            self.world.tasks.iter().filter(inside).map(|row| row.id.clone()).collect();
        let mut links = Vec::new();
        for id in &tasks {
            let old = self.world.tasks.get(id).and_then(|row| row.bin.clone());
            links.extend(old.into_iter().flat_map(|old| old.dependencies));
            self.bring_back(id);
        }
        for id in &tasks {
            self.bring_back_subtasks(id);
        }
        self.bring_back_links(&links);
        Ok(())
    }
}

/// The name of a folder as Wrike keeps it.
fn plain(title: &str) -> String {
    title.replace([',', '/', '\\', '"'], " ")
}
