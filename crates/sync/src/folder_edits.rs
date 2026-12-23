//! Judging edits of folders, and of what goes into them.
//!
//! Wrike deletes a folder with everything in it, also what this user cannot see. So before a folder
//! is deleted, two questions are asked: what the folder says about its own folders, and which tasks
//! are in it. Lists lag behind, so what they say is compared with what the store has, and whatever
//! does not fit together is read by itself. If in doubt, the folder is not empty.

use std::collections::BTreeSet;

use api::{Id, wire};
use model::{BackendError, Catalog, Edit, Folder, FolderId, FolderKind, TaskId, replay};
use store::{Entity, Intent, Trouble};

use crate::decide::{JUST_READ, Judge, Outcome, Verdict, aside};
use crate::job::{Found, Subject};
use crate::{Ms, Result, SECOND};

const ERASED: &str = "The folder was erased in Wrike and cannot be brought back.";
const NOT_TOLD: &str = "Wrike would not say which tasks are in this folder, so it was not deleted. \
    Look at the folder in Wrike, then try again or discard the change.";
/// If the list of tasks in a folder was refused this many times in a row, it stays that way.
const MOST_REFUSALS: u32 = 10;
const FOLDER_GONE: Verdict = Verdict::Do(Outcome::Aside(Trouble::FolderGone));

/// Whether something is in a folder.
enum Inside {
    Yes,
    No,
    /// Look at this first.
    Unknown(Verdict),
}

impl Subject {
    /// What an answer is about, if it is not something new.
    pub fn entity(self) -> Option<Entity> {
        Some(match self {
            Self::Task(task) | Self::LinksOf(task) | Self::Comments(task) | Self::Files(task) => {
                Entity::Task(task)
            }
            Self::Link(link) => Entity::Link(link),
            Self::Comment(comment) | Self::Replies(comment) => Entity::Comment(comment),
            Self::Folder(folder) | Self::Inside(folder) => Entity::Folder(folder),
            Self::Created(_) => return None,
        })
    }
}

/// The folder that has to be there for an edit to make sense, other than the one that it changes.
fn place_of(edit: &Edit) -> Option<FolderId> {
    match edit {
        Edit::CreateTask(new) => new.folder,
        Edit::CreateFolder(new) => Some(new.parent),
        Edit::AddFolder(_, folder) => Some(*folder),
        _ => None,
    }
}

impl Judge<'_> {
    /// What keeps an edit from being sent because of the folder that it puts something into.
    pub fn place(&self, intent: &Intent, since: Ms, was_refused: bool) -> Result<Option<Verdict>> {
        let Some(folder) = place_of(&intent.edit) else { return Ok(None) };
        if !was_refused && !self.view.is_folder_gone(folder)? {
            return Ok(None);
        }
        // The user may have brought it back in Wrike, or it was deleted just now.
        let subject = Subject::Folder(folder);
        Ok(match self.look(subject, since) {
            None => Some(Verdict::Look(subject, since)),
            Some(found) => self.is_gone(folder, found)?.then_some(FOLDER_GONE),
        })
    }

    fn is_gone(&self, folder: FolderId, found: &Found) -> Result<bool> {
        Ok(matches!(found, Found::Gone) || self.view.is_folder_gone(folder)?)
    }

    /// An edit that changes a folder.
    pub fn folder(
        &self,
        intent: &Intent,
        folder: FolderId,
        since: Ms,
        is_quick: bool,
    ) -> Result<Verdict> {
        let is_deletion = matches!(intent.edit, Edit::DeleteFolder(_));
        if is_deletion && self.is_being_emptied(intent, folder)? {
            return Ok(Verdict::Wait);
        }
        let inside = Subject::Inside(folder);
        if is_deletion && self.just_read(inside, since).is_none() && self.is_put_off(inside)? {
            // The other answer would be too old by then.
            return Ok(Verdict::Look(inside, since));
        }
        let subject = Subject::Folder(folder);
        let Some(found) = self.just_read(subject, since) else {
            return Ok(Verdict::Look(subject, since));
        };
        if is_quick {
            return Ok(Verdict::Unsure);
        }
        let is_gone = self.is_gone(folder, found)?;
        match (&intent.edit, is_gone) {
            (Edit::DeleteFolder(_), true) | (Edit::RestoreFolder(_), false) => {
                Ok(Verdict::Do(Outcome::Seen))
            }
            (Edit::DeleteFolder(_), false) => match self.folder_deletion(folder, found, since)? {
                Verdict::Send => self.deletion(intent),
                verdict => Ok(verdict),
            },
            (Edit::RestoreFolder(_), true) if matches!(found, Found::Gone) => Ok(aside(ERASED)),
            (Edit::RestoreFolder(_), true) => Ok(Verdict::Send),
            (_, true) => Ok(FOLDER_GONE),
            (_, false) => self.compare(intent),
        }
    }

    /// What to ask together with the folder that a deletion needs, so that less time passes before
    /// it is deleted. `None` if the folder cannot be asked now, because then this is too early.
    pub fn asked_with(&self, folder: FolderId, since: Ms) -> Result<Option<(Subject, Ms)>> {
        let inside = Subject::Inside(folder);
        let is_missing = self.just_read(inside, since).is_none();
        let is_in_time = is_missing && !self.is_put_off(Subject::Folder(folder))?;
        Ok(is_in_time.then_some((inside, since)))
    }

    /// Whether a question about a folder failed and has to wait before it is asked again.
    fn is_put_off(&self, subject: Subject) -> Result<bool> {
        let at = self.setback(subject)?.map_or(0, |setback| setback.not_before);
        if at > self.now {
            self.until.set(self.until.get().min(at));
        }
        Ok(at > self.now)
    }

    /// Whether the user has deleted something in a folder, or taken it out, and Wrike does not have
    /// that yet. After an undo and a redo, such an edit can come after the deletion of the folder.
    fn is_being_emptied(&self, intent: &Intent, folder: FolderId) -> Result<bool> {
        let others = self.push.line.all().filter(|other| other.id != intent.id);
        for other in others.filter(|other| other.state.is_live()) {
            let is_inside = match other.edit {
                Edit::RemoveFolder(_, place) => place == folder,
                Edit::DeleteTask(task) => {
                    let there = self.view.server_task(task)?;
                    there.is_some_and(|task| task.folders.contains(&folder))
                }
                Edit::DeleteFolder(child) => self.view.is_folder_in(child, folder)?,
                _ => false,
            };
            if is_inside {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Deletes a folder only if nothing at all is in it.
    fn folder_deletion(&self, folder: FolderId, found: &Found, since: Ms) -> Result<Verdict> {
        let subject = Subject::Inside(folder);
        let tasks = match self.just_read(subject, since) {
            None => return Ok(Verdict::Look(subject, since)),
            Some(Found::Tasks(tasks)) => tasks,
            Some(_) if self.refusals.get(&folder).is_some_and(|many| *many >= MOST_REFUSALS) => {
                return Ok(aside(NOT_TOLD));
            }
            // It was there a moment ago, so somebody else is at work.
            Some(_) => return Ok(self.look_later(subject)),
        };
        let Found::Folder(told) = found else { return Ok(self.look_later(subject)) };

        let mut counts = [0, 0];
        // Tasks in folders further down.
        let mut deeper = 0;
        let listed: BTreeSet<TaskId> = tasks
            .iter()
            .filter_map(|row| self.view.task_by_remote(&row.id).ok().flatten())
            .collect();
        let ids: BTreeSet<&Id> = tasks.iter().map(|row| &row.id).collect();
        for row in tasks {
            let is_direct = row.parent_ids.iter().flatten().any(|id| *id == told.id);
            if !is_direct && row.super_task_ids.iter().flatten().any(|id| ids.contains(id)) {
                // It hangs below another one that counts.
                continue;
            }
            match self.is_listed_inside(folder, row, is_direct)? {
                Inside::Yes if is_direct => counts[1] += 1,
                Inside::Yes => deeper += 1,
                Inside::No => {}
                Inside::Unknown(verdict) => return Ok(verdict),
            }
        }
        for task in self.view.tasks_there(folder)? {
            if listed.contains(&task) || self.reads.suspects.contains_key(&task) {
                continue;
            }
            // The list may lag behind, or the task has left in the meantime.
            let subject = Subject::Task(task);
            if self.just_read(subject, since).is_none() {
                return Ok(Verdict::Look(subject, since));
            }
            counts[1] += 1;
        }

        let mut named = BTreeSet::new();
        for id in told.child_ids.iter().flatten() {
            let child = self.view.folder_by_remote(id)?;
            named.extend(child);
            match self.is_named_inside(folder, child, since)? {
                Inside::Yes => counts[0] += 1,
                Inside::No => {}
                Inside::Unknown(verdict) => return Ok(verdict),
            }
        }
        for child in self.view.folders_there(folder)? {
            if named.contains(&child) {
                continue;
            }
            let subject = Subject::Folder(child);
            match self.just_read(subject, since) {
                None => return Ok(Verdict::Look(subject, since)),
                Some(Found::Gone) => {}
                Some(_) => counts[0] += 1,
            }
        }
        if counts == [0, 0] {
            counts[1] = deeper;
        }
        let title = told.title.clone().unwrap_or_default();
        Ok(match contents(folder, title, counts) {
            Some(message) => aside(&message),
            None => Verdict::Send,
        })
    }

    /// Asks again in a moment. Lists catch up by then.
    fn look_later(&self, subject: Subject) -> Verdict {
        let came = self.push.looks.get(&subject).map_or(self.now, |look| look.came);
        Verdict::Later((came + JUST_READ + 1).max(self.now + SECOND))
    }

    /// Whether a task is really in a folder whose list has it, directly or in a folder further
    /// down.
    fn is_listed_inside(
        &self,
        folder: FolderId,
        row: &wire::Task,
        is_direct: bool,
    ) -> Result<Inside> {
        let Some(task) = self.view.task_by_remote(&row.id)? else { return Ok(Inside::Yes) };
        let mut homes = vec![folder];
        if !is_direct {
            homes.clear();
            for id in row.parent_ids.iter().flatten() {
                homes.extend(self.view.folder_by_remote(id)?);
            }
        }
        let is_elsewhere = match self.view.server_task(task)? {
            Some(known) => {
                !homes.is_empty() && homes.iter().all(|home| !known.folders.contains(home))
            }
            None => self.view.is_in_bin(task)?,
        };
        if !is_elsewhere {
            return Ok(Inside::Yes);
        }
        if row.updated_date < self.view.changed_at(task)? {
            // The list is behind.
            return Ok(Inside::No);
        }
        let inside = Subject::Inside(folder);
        let subject = Subject::Task(task);
        let since = self.push.looks.get(&inside).map_or(self.now, |look| look.at);
        Ok(Inside::Unknown(match self.look(subject, since) {
            None => Verdict::Look(subject, since),
            Some(_) => self.look_later(inside),
        }))
    }

    /// Whether a folder is really in the one that names it.
    fn is_named_inside(
        &self,
        folder: FolderId,
        child: Option<FolderId>,
        since: Ms,
    ) -> Result<Inside> {
        let Some(child) = child else { return Ok(Inside::Yes) };
        let is_there = || -> Result<bool> {
            Ok(self.view.is_folder_here(child)? && self.view.is_folder_in(child, folder)?)
        };
        // Wrike also names folders that it does not show to us.
        let is_hidden = !self.view.is_folder_here(child)? && !self.view.is_folder_gone(child)?;
        if is_hidden || is_there()? {
            return Ok(Inside::Yes);
        }
        let subject = Subject::Folder(child);
        Ok(match self.just_read(subject, since) {
            None => Inside::Unknown(Verdict::Look(subject, since)),
            Some(Found::Gone) => Inside::Yes,
            Some(_) if is_there()? => Inside::Yes,
            Some(_) => Inside::No,
        })
    }

    /// What became of an edit of a folder whose answer was lost. `None` if it does not show.
    pub fn effect_on_folder(
        &self,
        intent: &Intent,
        folder: FolderId,
        found: &Found,
    ) -> Result<Option<Verdict>> {
        let is_gone = self.is_gone(folder, found)?;
        Ok(match (&intent.edit, is_gone) {
            (Edit::DeleteFolder(_), true) | (Edit::RestoreFolder(_), false) => {
                Some(Verdict::Do(Outcome::Seen))
            }
            (Edit::DeleteFolder(_), false) => None,
            (Edit::RestoreFolder(_), true) => matches!(found, Found::Gone).then(|| aside(ERASED)),
            // The judgment of an unsent edit says the rest.
            (_, true) => Some(Verdict::Do(Outcome::Again)),
            (_, false) => self.shows(intent)?.then_some(Verdict::Do(Outcome::Seen)),
        })
    }
}

/// The words that tell the user what is in a folder, the same as for one that is not empty here.
/// `None` if there is nothing.
fn contents(id: FolderId, title: String, [folders, tasks]: [usize; 2]) -> Option<String> {
    let folder = Folder {
        id,
        title,
        kind: FolderKind::Folder,
        parents: Vec::new(),
        children: vec![id; folders],
        workflow: None,
        columns: Vec::new(),
        permalink: None,
    };
    let catalog = Catalog { folders: [(id, folder)].into(), ..Catalog::default() };
    match replay::check_folder(&catalog, &Edit::DeleteFolder(id), tasks) {
        Ok(()) => None,
        Err(BackendError::Invalid(message)) => Some(message),
        Err(error) => Some(error.to_string()),
    }
}
