//! Who has deleted what, and what went or comes back with it, as far as the list of changes tells.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use model::{Edit, FolderId, Task, TaskId};

use super::Said;
use super::draft::Known;
use super::places::is_in_a_folder;
use super::sight::{Sight, sorry};
use crate::book::Change;

/// Who put something into the recycle bin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Deleter {
    ThisAgent,
    /// The user has changed since where it may change something.
    ThisAgentWithOtherRules,
    SomebodyElse,
}

/// What a change has to do with a task or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Nothing,
    /// It was there then, or this brought it back.
    There,
    Deleted,
}

/// With a snapshot, only what happened after it was `taken` counts: it was still there then,
/// whatever the agent did before. Without one, only what the agent has deleted by its name.
pub(super) fn who_deleted(sight: &Sight, id: TaskId, taken: Option<Timestamp>) -> Deleter {
    find_deleter(sight, taken, |change| part_of(change, id, taken.is_some()))
}

/// `with_along` counts as deleted what went along with another task.
fn part_of(change: &Change, id: TaskId, with_along: bool) -> Part {
    let along = &change.went_along;
    let went_along = along.deleted.values().any(|below| below.contains(&id));
    let is_named = change.tasks.contains(&id) || change.created.contains(&id);
    match change.deleted.iter().any(|gone| gone.0 == id) {
        true => Part::Deleted,
        false if went_along && with_along => Part::Deleted,
        false if went_along || is_named || along.restored.contains(&id) => Part::There,
        false => Part::Nothing,
    }
}

/// The task that this agent has deleted last and that took this one along, if nothing has happened
/// to either since.
pub(super) fn went_along_with(sight: &Sight, id: TaskId) -> Option<TaskId> {
    let latest =
        sight.host.changes().into_iter().find(|change| part_of(change, id, true) != Part::Nothing);
    let change = latest.filter(|change| !change.is_taken_back)?;
    if change.client != sight.client.id || change.deleted.iter().any(|gone| gone.0 == id) {
        return None;
    }
    change.went_along.deleted.iter().find(|(_, below)| below.contains(&id)).map(|(top, _)| *top)
}

pub(super) fn who_deleted_folder(sight: &Sight, id: FolderId, taken: Option<Timestamp>) -> Deleter {
    find_deleter(sight, taken, |change| {
        match change.deleted_folders.iter().any(|gone| gone.0 == id) {
            true => Part::Deleted,
            false if change.into.contains(&id) || change.folders.contains(&id) => Part::There,
            false => Part::Nothing,
        }
    })
}

fn find_deleter(
    sight: &Sight,
    since: Option<Timestamp>,
    part: impl Fn(&Change) -> Part,
) -> Deleter {
    // Latest first, of all agents. If it was there since, somebody else has deleted it.
    for change in sight.host.changes() {
        match part(&change) {
            Part::Nothing => continue,
            // It was there again after that.
            Part::Deleted if change.is_taken_back => {}
            Part::Deleted
                if change.client == sight.client.id
                    && since.is_none_or(|since| change.at >= since) =>
            {
                return match change.reach == sight.access().reach() {
                    true => Deleter::ThisAgent,
                    false => Deleter::ThisAgentWithOtherRules,
                };
            }
            _ => {}
        }
        return Deleter::SomebodyElse;
    }
    Deleter::SomebodyElse
}

/// What goes with each task that is deleted. `below` has everything below each of them. Some of
/// that stays, because it is somewhere else as well, and some is deleted by its own name.
pub(super) async fn with_them(
    sight: &Sight,
    below: &HashMap<TaskId, HashSet<TaskId>>,
) -> Said<HashMap<TaskId, HashSet<TaskId>>> {
    let mut going: HashMap<TaskId, Task> = HashMap::new();
    for id in below.values().flatten().filter(|id| !below.contains_key(id)) {
        if !going.contains_key(id) {
            let detail = sight.backend().detail(*id).await.map_err(|error| sorry(&error))?;
            going.insert(*id, detail.task);
        }
    }
    let mut stays = Vec::new();
    for (id, task) in &going {
        if is_in_a_folder(sight.backend(), &sight.catalog, &task.folders).await? {
            stays.push(*id);
        }
    }
    going.retain(|id, _| !stays.contains(id));
    // Rows can still name tasks that were deleted before.
    let parents = going.values().flat_map(|task| &task.parents).copied().collect();
    let gone = sight.backend().in_bin(parents, Vec::new()).await;
    let gone = gone.map_err(|error| sorry(&error))?.tasks;
    loop {
        let goes =
            |id: &TaskId| below.contains_key(id) || going.contains_key(id) || gone.contains(id);
        let stays = going.values().filter(|task| !task.parents.iter().all(goes));
        let stays: Vec<TaskId> = stays.map(|task| task.id).collect();
        if stays.is_empty() {
            break;
        }
        going.retain(|id, _| !stays.contains(id));
    }
    let with = |top: TaskId| {
        let mut with = HashSet::new();
        loop {
            let is_below = |id: &TaskId| *id == top || with.contains(id);
            let more = going.values().filter(|task| !with.contains(&task.id));
            let more = more.filter(|task| task.parents.iter().any(is_below));
            let more: Vec<TaskId> = more.map(|task| task.id).collect();
            if more.is_empty() {
                break with;
            }
            with.extend(more);
        }
    };
    Ok(below.keys().map(|top| (*top, with(*top))).collect())
}

/// The tasks that come back with what is restored. A folder brings back everything that was in it.
/// Of a task, this is only what an agent has deleted with it, because what was deleted by its own
/// name may stay where it is.
pub(super) fn back_with_them(sight: &Sight, known: &Known, edits: &[Edit]) -> HashSet<TaskId> {
    let mut back: HashSet<TaskId> = known.was_there_folders.values().flatten().copied().collect();
    let changes = sight.host.changes();
    for edit in edits {
        let Edit::RestoreTask(id) = edit else { continue };
        let latest = changes.iter().find_map(|change| change.went_along.deleted.get(id));
        back.extend(latest.into_iter().flatten());
    }
    back
}
