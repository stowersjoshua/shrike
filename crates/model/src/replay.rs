//! What an edit does to a task or a folder.
//!
//! Views show the server's state with the user's edits applied on top. Every backend uses these
//! functions for that, so an edit looks the same offline, online and in the demo data.

mod folders;

pub use folders::*;

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use crate::{
    BackendError, Catalog, Edit, FieldValue, Link, LinkId, LinkKind, NewFolder, NewTask, Schedule,
    Side, StatusGroup, StatusId, SyncState, Task, TaskId, limits,
};

/// What replaying needs besides the task and the edit.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub catalog: &'a Catalog,
    /// When the user made the edit.
    pub at: Timestamp,
    /// The new place in the manual order, for [`Edit::MoveNextTo`] and [`Edit::CreateTask`].
    /// Get it from [`rank_next_to`] or [`rank_between`]. Without it a moved task stays where it
    /// is, and a new one goes to the end.
    pub rank: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The row is as it was: the edit is for another task, is not visible in a row (a comment, a
    /// description) or sets what is already there.
    Unchanged,
    Changed,
    /// The task is now in the recycle bin and must leave every view.
    Deleted,
    Restored,
}

/// Applies one edit to a task's row.
///
/// Leaves [`Task::sync`] alone, because only the backend knows whether the edit was sent.
pub fn apply(task: &mut Task, edit: &Edit, cx: &Context) -> Effect {
    if edit.task() != Some(task.id) {
        return Effect::Unchanged;
    }
    let changed = match edit {
        Edit::DeleteTask(_) => return Effect::Deleted,
        Edit::RestoreTask(_) => return Effect::Restored,
        Edit::SetTitle(_, title) => set(&mut task.title, title.clone()),
        Edit::SetStatus(_, status) => set_status(task, *status, cx),
        Edit::SetImportance(_, importance) => set(&mut task.importance, *importance),
        Edit::SetSchedule(_, schedule) => set(&mut task.schedule, *schedule),
        Edit::SetField(_, field, value) => match value.as_ref().filter(|value| !is_blank(value)) {
            Some(value) => task.fields.insert(*field, value.clone()).as_ref() != Some(value),
            None => task.fields.remove(field).is_some(),
        },
        Edit::AddAssignee(_, person) => add(&mut task.assignees, *person),
        Edit::RemoveAssignee(_, person) => remove(&mut task.assignees, person),
        Edit::AddFolder(_, folder) => add(&mut task.folders, *folder),
        Edit::RemoveFolder(_, folder) => remove(&mut task.folders, folder),
        Edit::AddParent(_, parent) => *parent != task.id && add(&mut task.parents, *parent),
        Edit::RemoveParent(_, parent) => remove(&mut task.parents, parent),
        Edit::MoveNextTo { .. } => match cx.rank {
            Some(rank) => set(&mut task.rank, rank.to_owned()),
            None => false,
        },
        Edit::AddAttachment { .. } => {
            task.attachment_count += 1;
            true
        }
        Edit::SetDescription(..)
        | Edit::AddComment { .. }
        | Edit::CreateTask(_)
        | Edit::AddLink { .. }
        | Edit::ChangeLink { .. }
        | Edit::RemoveLink(_)
        | Edit::ChangeComment { .. }
        | Edit::DeleteComment(_)
        | Edit::CreateFolder(_)
        | Edit::RenameFolder(..)
        | Edit::DeleteFolder(_)
        | Edit::RestoreFolder(_) => false,
    };
    if !changed {
        return Effect::Unchanged;
    }
    task.updated = task.updated.max(cx.at);
    Effect::Changed
}

/// The row of a task that exists only here so far. `parent` is the task named by
/// [`NewTask::parent`]; its status decides the workflow when there is no folder.
pub fn create(id: TaskId, new: &NewTask, parent: Option<&Task>, cx: &Context) -> Task {
    let workflow = match new.folder {
        Some(folder) => cx.catalog.workflow_of(folder),
        None => parent.and_then(|p| cx.catalog.statuses.get(&p.status)).map(|s| s.workflow),
    };
    // An id that is in no catalog is shown like any other status we do not know yet.
    let status = new.status.or_else(|| cx.catalog.default_status(workflow)).unwrap_or(StatusId(0));
    let mut assignees = Vec::with_capacity(new.assignees.len());
    for person in &new.assignees {
        add(&mut assignees, *person);
    }
    Task {
        id,
        title: new.title.clone(),
        status,
        importance: new.importance,
        schedule: new.schedule,
        assignees,
        folders: new.folder.into_iter().collect(),
        parents: new.parent.into_iter().collect(),
        rank: cx.rank.unwrap_or_default().to_owned(),
        author: cx.catalog.me,
        created: cx.at,
        updated: cx.at,
        completed: is_completed(status, cx.catalog).then_some(cx.at),
        fields: Default::default(),
        item_type: None,
        attachment_count: 0,
        comment_count: 0,
        recurring: false,
        permalink: None,
        sync: SyncState::Pending,
    }
}

/// Applies an edit to a list of links. `new_id` names a link that the edit adds.
/// Returns whether anything changed.
pub fn apply_to_links(links: &mut Vec<Link>, edit: &Edit, new_id: LinkId) -> bool {
    match *edit {
        Edit::AddLink { predecessor, successor, kind, lag } => {
            let exists =
                links.iter().any(|l| (l.predecessor, l.successor) == (predecessor, successor));
            if !exists {
                links.push(Link { id: new_id, predecessor, successor, kind, lag });
            }
            !exists
        }
        Edit::ChangeLink { link, kind, lag } => {
            links.iter_mut().find(|l| l.id == link).is_some_and(|found| {
                let new = Link { kind, lag, ..*found };
                set(found, new)
            })
        }
        Edit::RemoveLink(link) => {
            let before = links.len();
            links.retain(|l| l.id != link);
            links.len() != before
        }
        _ => false,
    }
}

/// How to take an edit back.
#[derive(Clone, Debug, PartialEq)]
pub enum Inverse {
    /// The edit changed nothing, so there is nothing to take back.
    Nothing,
    Edit(Edit),
    /// The row does not hold the old value, such as a description or the place in the manual
    /// order. The backend has to remember it.
    Unknown,
}

/// The edit that restores `before`, the task as it was before `edit`.
pub fn inverse(before: &Task, edit: &Edit) -> Inverse {
    let id = before.id;
    if edit.task() != Some(id) {
        return Inverse::Unknown;
    }
    let undo = |changes: bool, back: Edit| {
        if changes { Inverse::Edit(back) } else { Inverse::Nothing }
    };
    match edit {
        Edit::DeleteTask(_) => Inverse::Edit(Edit::RestoreTask(id)),
        Edit::RestoreTask(_) => Inverse::Edit(Edit::DeleteTask(id)),
        Edit::SetTitle(_, new) => {
            undo(*new != before.title, Edit::SetTitle(id, before.title.clone()))
        }
        Edit::SetStatus(_, new) => undo(*new != before.status, Edit::SetStatus(id, before.status)),
        Edit::SetImportance(_, new) => {
            undo(*new != before.importance, Edit::SetImportance(id, before.importance))
        }
        Edit::SetSchedule(_, new) => {
            undo(*new != before.schedule, Edit::SetSchedule(id, before.schedule))
        }
        Edit::SetField(_, field, new) => {
            let old = before.fields.get(field);
            let new = new.as_ref().filter(|value| !is_blank(value));
            undo(new != old, Edit::SetField(id, *field, old.cloned()))
        }
        Edit::AddAssignee(_, p) => {
            undo(!before.assignees.contains(p), Edit::RemoveAssignee(id, *p))
        }
        Edit::RemoveAssignee(_, p) => undo(before.assignees.contains(p), Edit::AddAssignee(id, *p)),
        Edit::AddFolder(_, f) => undo(!before.folders.contains(f), Edit::RemoveFolder(id, *f)),
        Edit::RemoveFolder(_, f) => undo(before.folders.contains(f), Edit::AddFolder(id, *f)),
        Edit::AddParent(_, p) => undo(!before.parents.contains(p), Edit::RemoveParent(id, *p)),
        Edit::RemoveParent(_, p) => undo(before.parents.contains(p), Edit::AddParent(id, *p)),
        _ => Inverse::Unknown,
    }
}

/// Refuses edits that can never make sense, with a message for the user.
///
/// Whether the tasks exist, and whether Wrike's rules allow the edit, is not decided here.
/// [`check_folder`] does that for folders.
pub fn check(edit: &Edit) -> Result<(), BackendError> {
    match edit {
        Edit::SetTitle(_, title) => check_title(title),
        Edit::SetSchedule(_, schedule) => check_schedule(schedule),
        Edit::SetField(_, _, Some(FieldValue::Raw(_))) => {
            invalid("This field has a format that can only be edited in Wrike.")
        }
        Edit::CreateTask(new) => {
            check_title(&new.title)?;
            check_schedule(&new.schedule)?;
            if new.folder.is_none() && new.parent.is_none() {
                return invalid("Choose a folder or a parent task for the new task.");
            }
            Ok(())
        }
        Edit::AddParent(task, parent) if task == parent => {
            invalid("A task cannot be its own subtask.")
        }
        Edit::MoveNextTo { task, anchor, .. } if task == anchor => {
            invalid("A task cannot be moved next to itself.")
        }
        Edit::AddLink { predecessor, successor, .. } if predecessor == successor => {
            invalid("A task cannot depend on itself.")
        }
        Edit::AddComment { markup, .. } | Edit::ChangeComment { markup, .. }
            if markup.trim().is_empty() =>
        {
            invalid("Write something before sending the comment.")
        }
        Edit::CreateFolder(NewFolder { title, .. }) | Edit::RenameFolder(_, title)
            if title.trim().is_empty() =>
        {
            invalid("Give the folder a name.")
        }
        _ => Ok(()),
    }
}

/// Refuses a link that Wrike would refuse, or that would make tasks wait for each other in a
/// circle. `links` are all links known so far.
pub fn check_link(
    links: &[Link],
    predecessor: &Task,
    successor: &Task,
    kind: LinkKind,
) -> Result<(), BackendError> {
    let (from, to) = (predecessor.id, successor.id);
    if links.iter().any(|l| (l.predecessor, l.successor) == (from, to)) {
        return invalid("These tasks are already linked.");
    }
    if creates_cycle(links, from, to) {
        return invalid("This link would make the tasks wait for each other in a circle.");
    }
    let planned = |task: &Task| matches!(task.schedule, Schedule::Planned { .. });
    let dated = |task: &Task| task.schedule.due().is_some();
    let (from_ok, to_ok) = match kind {
        LinkKind::FinishToStart => (dated(predecessor), planned(successor)),
        LinkKind::StartToStart => (planned(predecessor), planned(successor)),
        LinkKind::FinishToFinish => (dated(predecessor), dated(successor)),
        LinkKind::StartToFinish => (planned(predecessor), dated(successor)),
    };
    for (ok, task) in [(from_ok, predecessor), (to_ok, successor)] {
        if !ok {
            return Err(BackendError::Invalid(format!(
                "“{}” needs a start and a due date for this kind of link.",
                task.title
            )));
        }
    }
    Ok(())
}

/// Whether `successor` already leads back to `predecessor`, or is the same task.
pub fn creates_cycle(links: &[Link], predecessor: TaskId, successor: TaskId) -> bool {
    let mut next: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    for link in links {
        next.entry(link.predecessor).or_default().push(link.successor);
    }
    let mut seen = HashSet::from([successor]);
    let mut open = vec![successor];
    while let Some(task) = open.pop() {
        if task == predecessor {
            return true;
        }
        let after = next.get(&task).into_iter().flatten().copied();
        open.extend(after.filter(|task| seen.insert(*task)));
    }
    false
}

/// A rank directly next to `anchor`. `others` are the ranks of all other tasks, in any order,
/// without the task that moves.
pub fn rank_next_to<'a>(
    anchor: &str,
    side: Side,
    others: impl IntoIterator<Item = &'a str>,
) -> String {
    let others = others.into_iter();
    match side {
        Side::Above => rank_between(others.filter(|r| *r > anchor).min(), Some(anchor)),
        Side::Below => rank_between(Some(anchor), others.filter(|r| *r < anchor).max()),
    }
}

/// A rank between two neighbors, for display until the server sends the real one. Never send it.
///
/// The order is descending, so `above` is the larger text. `None` means there is no neighbor.
/// If there is no room, which Wrike's fixed-length ranks do not cause, the result equals one of
/// the neighbors.
pub fn rank_between(above: Option<&str>, below: Option<&str>) -> String {
    let below = below.unwrap_or_default();
    match above.map(|above| above.strip_prefix(below)) {
        // Whatever follows `below` stays under `above`, because they differ earlier.
        None | Some(None) => format!("{below}8"),
        Some(Some(room)) => format!("{below}{}", half(room)),
    }
}

/// Text that is not empty, sorts before `limit` and does not end in 0, so that there is always
/// room for another one in front of it.
fn half(limit: &str) -> String {
    let zeros = limit.len() - limit.trim_start_matches('0').len();
    let head = &limit[..zeros];
    match limit[zeros..].chars().next() {
        Some(c) if c > '8' => format!("{head}8"),
        Some('1') => format!("{head}08"),
        Some(c @ '2'..='8') => {
            format!(
                "{head}{}",
                char::from_digit(c.to_digit(10).unwrap_or(2) / 2, 10).unwrap_or('1')
            )
        }
        _ => head.strip_suffix('0').unwrap_or_default().to_owned(),
    }
}

fn set_status(task: &mut Task, status: StatusId, cx: &Context) -> bool {
    if !set(&mut task.status, status) {
        return false;
    }
    task.completed = is_completed(status, cx.catalog).then(|| task.completed.unwrap_or(cx.at));
    true
}

fn is_completed(status: StatusId, catalog: &Catalog) -> bool {
    catalog.status_group(status) == StatusGroup::Completed
}

/// Values that mean "not set". [`Task::fields`] only holds fields that have a value.
fn is_blank(value: &FieldValue) -> bool {
    match value {
        FieldValue::Text(text) | FieldValue::Number(text) | FieldValue::Choice(text) => {
            text.is_empty()
        }
        FieldValue::Choices(choices) => choices.is_empty(),
        FieldValue::Contacts(people) => people.is_empty(),
        FieldValue::Date(_)
        | FieldValue::Duration(_)
        | FieldValue::Checkbox(_)
        | FieldValue::Raw(_) => false,
    }
}

fn set<T: PartialEq>(slot: &mut T, new: T) -> bool {
    let changed = *slot != new;
    *slot = new;
    changed
}

fn add<T: PartialEq>(list: &mut Vec<T>, item: T) -> bool {
    let missing = !list.contains(&item);
    if missing {
        list.push(item);
    }
    missing
}

fn remove<T: PartialEq>(list: &mut Vec<T>, item: &T) -> bool {
    let before = list.len();
    list.retain(|other| other != item);
    list.len() != before
}

fn check_title(title: &str) -> Result<(), BackendError> {
    if title.trim().is_empty() { invalid("Give the task a title.") } else { Ok(()) }
}

fn check_schedule(schedule: &Schedule) -> Result<(), BackendError> {
    if let Schedule::Planned { start, due, .. } = schedule
        && start > due
    {
        return invalid("The start must not be after the due date.");
    }
    if schedule.duration().is_some_and(|minutes| minutes < 0) {
        return invalid("The duration must not be negative.");
    }
    match limits::passed(schedule) {
        Some(limit) => invalid(&format!("{limit}.")),
        None => Ok(()),
    }
}

fn invalid(message: &str) -> Result<(), BackendError> {
    Err(BackendError::Invalid(message.to_owned()))
}
