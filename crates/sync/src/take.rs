//! Taking in tasks, and noticing what else has to be read because of them.

use std::collections::BTreeSet;

use api::{Id, wire};
use model::{Catalog, FolderId, Task, TaskId, WorkflowId};
use store::{Applied, Entity, RequestNo, Store, Tx, View};

use crate::job::{Subject, What};
use crate::scan::is_outside;
use crate::{Engine, MINUTE, Result, SECOND};

/// Which answer a task came with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum From {
    /// The first load, or the first look at a folder.
    Load,
    Changes,
    Bin,
    ById,
}

impl Engine {
    pub(crate) fn take_tasks(
        &mut self,
        tx: &mut Tx<'_>,
        tasks: &[wire::Task],
        asked: RequestNo,
        from: From,
    ) -> Result<()> {
        let root = tx.view()?.root_folder()?;
        for task in tasks {
            self.take_task(tx, task, asked, from, root.as_ref())?;
        }
        Ok(())
    }

    fn take_task(
        &mut self,
        tx: &mut Tx<'_>,
        task: &wire::Task,
        asked: RequestNo,
        from: From,
        root: Option<&Id>,
    ) -> Result<()> {
        let is_deleted = task.scope.as_ref().is_some_and(wire::ItemScope::is_deleted);
        if from != From::Load {
            let view = tx.view()?;
            let known = view.task_by_remote(&task.id)?;
            let ours = task.metadata.iter().flatten().any(|entry| entry.key == store::MARK_KEY);
            if from == From::Bin && known.is_none() && !ours {
                // Old rubbish that nobody here has seen.
                return Ok(());
            }
            let was_here = is_here(&view, known)?;
            if from == From::ById && was_here && is_deleted {
                // Wrike no longer names its subtasks.
                self.probe_subtasks(&task.id);
            }
            if from != From::ById && known.is_some() && was_here == is_deleted {
                // It was deleted or came back, perhaps with subtasks, and Wrike does not always
                // report those. Reading it by id names them.
                self.marks.probe.insert(task.id.clone());
                if is_deleted {
                    self.probe_subtasks(&task.id);
                }
            }
        }

        let applied = tx.apply_task(task, asked)?;
        // Wrike tells whole seconds, so of two answers with the same time, the store cannot know
        // which one is late. The list comes again, and what it says for good is right.
        let is_late = |listed: &wire::Task| {
            listed.updated_date == task.updated_date
                && (applied != Applied::Stored || contradicts(listed, task))
        };
        if self.walks.seen.get(&task.id).is_some_and(is_late) {
            self.walks.seen.remove(&task.id);
        }
        if applied == Applied::Stored {
            self.family.note(task);
        }
        self.note_place(tx, task, is_deleted, root)?;
        if from == From::Load && self.marks.left_out.is_empty() && self.push.looks.is_empty() {
            // Nothing to check, and thousands of these.
            return Ok(());
        }
        let view = tx.view()?;
        let Some(id) = view.task_by_remote(&task.id)? else { return Ok(()) };
        if from == From::ById {
            self.reads.was_read(&task.id, id, applied, self.now);
            for sub in task.sub_task_ids.iter().flatten() {
                let is_known_here = is_here(&view, view.task_by_remote(sub)?)?;
                if is_known_here == is_deleted && !self.reads.gave_up(sub, self.now) {
                    self.marks.probe.insert(sub.clone());
                }
            }
        }
        if applied != Applied::Stored {
            return Ok(());
        }
        self.reads.suspects.remove(&id);
        if from != From::ById {
            // Lists lag behind, so what was read by id may be newer than this.
            self.push.looks.remove(&Subject::Task(id));
        }
        let is_shown = match view.server_task(id)? {
            Some(shown) => {
                if from != From::Load {
                    self.look_at_names(&view, &*view.catalog()?, &shown, task, root)?;
                }
                true
            }
            None => false,
        };
        if is_shown && !self.marks.left_out.is_empty() && self.is_left_out(&view, id)? {
            tx.remove_outside(id)?;
        }
        Ok(())
    }

    /// Keeps the list of tasks that are in no folder that we know and below no task that is. Only
    /// a scan of the root folder can tell when one of them is erased.
    fn note_place(
        &mut self,
        tx: &mut Tx<'_>,
        task: &wire::Task,
        is_deleted: bool,
        root: Option<&Id>,
    ) -> Result<()> {
        let (Some(folders), Some(above)) = (&task.parent_ids, &task.super_task_ids) else {
            return Ok(());
        };
        let mut has_folder = false;
        if !folders.is_empty() {
            let view = tx.view()?;
            let catalog = view.catalog()?;
            for folder in folders.iter().filter(|folder| Some(*folder) != root) {
                let known = view.folder_by_remote(folder)?;
                has_folder |= known.is_some_and(|id| catalog.folders.contains_key(&id));
            }
        }
        let mut has_parent = false;
        if !is_deleted && !has_folder {
            let view = tx.view()?;
            for above in above.iter().filter(|above| !self.marks.loose.contains(*above)) {
                has_parent |= is_here(&view, view.task_by_remote(above)?)?;
            }
        }
        if is_deleted || has_folder || has_parent {
            self.marks.loose.remove(&task.id);
        } else if self.marks.loose.insert(task.id.clone()) {
            // What is below it is loose as well.
            self.probe_subtasks(&task.id);
        }
        Ok(())
    }

    /// Asks for all loose tasks again, unless a scan compares them. In the first load, subtasks can come before their parent,
    /// so some only seemed loose.
    pub(crate) fn probe_loose(&mut self, view: &View<'_>) -> Result<()> {
        let is_compared = self.compares_all(view)?;
        let catalog = view.catalog()?;
        let loose = &mut self.marks.loose;
        loop {
            let mut placed = Vec::new();
            for remote in loose.iter() {
                let Some(id) = view.task_by_remote(remote)? else { continue };
                let Some(task) = view.server_task(id)? else { continue };
                let mut has_place = task.folders.iter().any(|id| catalog.folders.contains_key(id));
                for parent in task.parents {
                    let above = view.remote_id(Entity::Task(parent))?;
                    has_place |= above.is_some_and(|above| !loose.contains(&above))
                        && is_here(view, Some(parent))?;
                }
                if has_place {
                    placed.push(remote.clone());
                }
            }
            if placed.is_empty() {
                break;
            }
            loose.retain(|remote| !placed.contains(remote));
        }
        if !is_compared {
            self.marks.probe.extend(loose.iter().cloned());
        }
        Ok(())
    }

    /// Asks for the reference data again when a task names something new.
    fn look_at_names(
        &mut self,
        view: &View<'_>,
        catalog: &Catalog,
        shown: &Task,
        told: &wire::Task,
        root: Option<&Id>,
    ) -> Result<()> {
        let status = catalog.statuses.get(&shown.status);
        let unknown_status = told.custom_status_id.is_some()
            && status.is_none_or(|status| status.workflow == WorkflowId(0));
        let unknown_name = unknown_status
            || shown.assignees.iter().any(|who| !catalog.contacts.contains_key(who))
            || shown.fields.keys().any(|field| !catalog.fields.contains_key(field));
        if unknown_name {
            self.hurry(What::Reference, 10 * MINUTE);
        }
        for folder in told.parent_ids.iter().flatten().filter(|id| Some(*id) != root) {
            let known = view.folder_by_remote(folder)?;
            let is_shown = known.is_some_and(|id| catalog.folders.contains_key(&id));
            // The user may have deleted it, and Wrike does not know that yet.
            if !is_shown && !known.map_or(Ok(false), |id| view.is_folder_here(id))? {
                self.hurry(What::Folders, 10 * SECOND);
                self.hurry(What::AllFolders, 10 * MINUTE);
            }
        }
        Ok(())
    }

    /// Whether a task is only in spaces that the user does not want. One that is also in a folder
    /// outside of all spaces stays.
    pub(crate) fn is_left_out(&self, view: &View<'_>, task: TaskId) -> Result<bool> {
        let catalog = view.catalog()?;
        let (mut tasks, mut folders) = (vec![task], Vec::new());
        let (mut seen_tasks, mut seen_folders) = (BTreeSet::new(), BTreeSet::new());
        while let Some(id) = tasks.pop() {
            if let Some(task) = view.server_task(id)?.filter(|_| seen_tasks.insert(id)) {
                folders.extend(task.folders);
                tasks.extend(task.parents);
            }
        }
        let mut found = false;
        while let Some(id) = folders.pop() {
            if !seen_folders.insert(id) {
                continue;
            }
            if catalog.synced.contains(&id) || is_outside(&catalog, id) {
                return Ok(false);
            }
            found |= catalog.spaces.contains(&id);
            folders.extend(catalog.folders.get(&id).into_iter().flat_map(|f| &f.parents));
        }
        Ok(found)
    }

    /// Changes which spaces are kept.
    pub(crate) fn set_synced(&mut self, store: &mut Store, wanted: &[FolderId]) -> Result<()> {
        self.push.is_stirred = true;
        self.write(store, |engine, tx| {
            let view = tx.view()?;
            let catalog = view.catalog()?;
            let mut left_out = BTreeSet::new();
            let mut synced = Vec::new();
            let mut going = Vec::new();
            for space in &catalog.spaces {
                let Some(remote) = view.remote_folder(*space)? else { continue };
                if wanted.contains(space) {
                    if engine.marks.left_out.contains(&remote) {
                        // Its tasks were removed, and the ids tell which ones to load again.
                        engine.marks.scans.remove(&remote);
                        engine.marks.taken_back.insert(remote.clone());
                        engine.scans.forget(&remote);
                    }
                    synced.push(*space);
                } else {
                    for task in view.tasks(model::Scope::Folder(*space))?.tasks {
                        going.push(task.id);
                    }
                    left_out.insert(remote);
                }
            }
            engine.marks.taken_back.retain(|space| !left_out.contains(space));
            engine.marks.left_out = left_out;
            tx.set_synced(&synced)?;
            let view = tx.view()?;
            let mut unwanted = Vec::new();
            for task in going {
                if engine.is_left_out(&view, task)? {
                    unwanted.push(task);
                }
            }
            for task in unwanted {
                tx.remove_outside(task)?;
            }
            if let Some(root) = tx.view()?.root_folder()? {
                // It names all tasks, so what it has listed until now does not fit any more.
                engine.scans.forget(&root);
                engine.marks.scans.remove(&root);
            }
            // Rows that are dropped now may be news later.
            engine.walks.seen.clear();
            Ok(())
        })
    }
}

/// Whether Wrike last told us that a task exists and is not deleted.
fn is_here(view: &View<'_>, task: Option<TaskId>) -> Result<bool> {
    Ok(match task {
        Some(task) => view.server_task(task)?.is_some(),
        None => false,
    })
}

/// Whether two answers about a task do not agree. What only one of them tells does not count.
fn contradicts(one: &wire::Task, other: &wire::Task) -> bool {
    fn differ<T: PartialEq>(one: &Option<T>, other: &Option<T>) -> bool {
        matches!((one, other), (Some(one), Some(other)) if one != other)
    }
    differ(&one.title, &other.title)
        || differ(&one.description, &other.description)
        || differ(&one.scope, &other.scope)
        || differ(&one.custom_status_id, &other.custom_status_id)
        || differ(&one.importance, &other.importance)
        || differ(&one.dates, &other.dates)
        || differ(&one.priority, &other.priority)
        || differ(&one.custom_fields, &other.custom_fields)
        || differ(&one.parent_ids, &other.parent_ids)
        || differ(&one.super_task_ids, &other.super_task_ids)
        || differ(&one.responsible_ids, &other.responsible_ids)
        || differ(&one.follower_ids, &other.follower_ids)
}

/// Whether what a list says about a task differs from what we have, in a way that Wrike does not
/// report as a change.
pub(crate) fn differs(view: &View<'_>, id: TaskId, listed: &wire::Task) -> Result<bool> {
    let Some(have) = view.server_task(id)? else { return Ok(true) };
    let root = view.root_folder()?;
    let mut folders = BTreeSet::new();
    for folder in listed.parent_ids.iter().flatten().filter(|id| Some(*id) != root.as_ref()) {
        folders.insert(view.folder_by_remote(folder)?);
    }
    let mut parents = BTreeSet::new();
    for parent in listed.super_task_ids.iter().flatten() {
        parents.insert(view.task_by_remote(parent)?);
    }
    let count = listed.attachment_count.and_then(|count| u32::try_from(count).ok());
    Ok(folders != have.folders.iter().copied().map(Some).collect()
        || parents != have.parents.iter().copied().map(Some).collect()
        || listed.priority.as_ref().is_some_and(|rank| *rank != have.rank)
        || count.is_some_and(|count| count != have.attachment_count))
}
