//! Decides whether an agent may make a change, and says what the change is.
//!
//! Everything here looks at the edits themselves and not at the tool that made them, so a new tool
//! cannot forget a rule. What an edit is about has to be in [`Known`], or it is refused.

use std::collections::{BTreeSet, HashMap, HashSet};

use model::{Edit, FolderId, Schedule, TaskId};

use super::Said;
use super::draft::{Draft, Known};
use super::sight::{Sight, no_task, sorry};
use super::text::new_mentions;
use super::words;
use crate::access::{Kind, Rule};
use crate::book::{Change, ChangeId};

/// Subtasks are followed down to this many tasks. Whoever has more has to delete by hand.
const MOST_BELOW: usize = 2000;

/// Something that an agent wants to do.
pub(super) struct Plan {
    pub action: Action,
    pub known: Known,
}

/// What can be compared, to see whether the user has agreed to the same.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Action {
    Submit(Vec<Edit>),
    TakeBack(ChangeId),
}

/// What becomes of a plan.
#[derive(Debug)]
pub(super) struct Verdict {
    pub rule: Rule,
    /// What it takes to take it back.
    pub back: BTreeSet<Kind>,
    /// Counts against the limit for an hour.
    pub size: u32,
    /// What it changes, and still exists afterward.
    pub tasks: Vec<TaskId>,
    pub folders: Vec<FolderId>,
    pub shown: Shown,
}

/// What the user sees if they are asked. If any of this is different after they have agreed, they
/// have agreed to something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Shown {
    pub label: String,
    pub details: Vec<String>,
}

/// What a change does besides what its edits say.
#[derive(Debug, Default)]
pub(super) struct Besides {
    /// The tasks below each one that is deleted. They go with it.
    pub below: HashMap<TaskId, HashSet<TaskId>>,
    /// The titles of tasks that wait for one whose dates change. Wrike moves them as well.
    pub followers: Vec<String>,
    reaches_too_far: bool,
}

impl From<Draft<'_>> for Plan {
    fn from(draft: Draft<'_>) -> Self {
        Self { action: Action::Submit(draft.edits), known: draft.known }
    }
}

impl From<ChangeId> for Plan {
    fn from(id: ChangeId) -> Self {
        Self { action: Action::TakeBack(id), known: Known::default() }
    }
}

/// Whether the agent may do this, asked or not. The error is for the agent.
pub(super) async fn judge(sight: &Sight, plan: &Plan) -> Said<Verdict> {
    let edits = match &plan.action {
        Action::Submit(edits) => edits,
        Action::TakeBack(id) => return judge_taking_back(sight, *id).await,
    };
    let (mut kinds, mut back) = (BTreeSet::new(), BTreeSet::new());
    for edit in edits {
        kinds.extend(kinds_of(sight, &plan.known, edit)?);
        back.extend(kinds_back(sight, &plan.known, edit)?);
    }
    let mut rule = rule_for(sight, &kinds)?;
    let (tasks, folders) = check_reach(sight, &plan.known, edits).await?;
    let mut besides = Besides::default();
    for edit in edits {
        if let Edit::DeleteTask(id) = edit {
            besides.below.insert(*id, check_below(sight, *id).await?);
        }
    }
    let moved = edits.iter().filter_map(|edit| match edit {
        Edit::SetSchedule(id, new) if !matches!(new, Schedule::Backlog { .. }) => Some(*id),
        _ => None,
    });
    follow(sight, moved.collect(), rule, &mut besides).await?;
    if besides.reaches_too_far {
        // The agent hears nothing about these tasks, but the user does.
        rule = Rule::Ask;
    }
    let size = size(edits, &besides);
    check_room(sight, size)?;
    let gone = |id: &TaskId| edits.contains(&Edit::DeleteTask(*id));
    let gone_folder = |id: &FolderId| edits.contains(&Edit::DeleteFolder(*id));
    Ok(Verdict {
        rule,
        back,
        size,
        shown: words::describe(sight, &plan.known, edits, &kinds, &besides),
        tasks: tasks.into_iter().filter(|id| !gone(id)).collect(),
        folders: folders.into_iter().filter(|id| !gone_folder(id)).collect(),
    })
}

async fn judge_taking_back(sight: &Sight, id: ChangeId) -> Said<Verdict> {
    let change = own_change(sight, id)?;
    if change.is_taken_back {
        return Err("This change was already taken back.".to_owned());
    }
    let mut rule = rule_for(sight, &change.back)?;
    let tasks: Vec<TaskId> = change.tasks.iter().chain(&change.created).copied().collect();
    let folders: Vec<FolderId> = change.into.iter().chain(&change.folders).copied().collect();
    let reached = sight.within_reach(&tasks).await?;
    let is_reached = change.reach == sight.access().reach()
        && tasks.iter().all(|id| reached.contains(id))
        && folders.iter().all(|id| check_folder(sight, *id).is_ok());
    if !is_reached {
        return Err("You may not change all of this any more. Ask the user to take this change \
                    back in the preferences of Shrike, under Agents."
            .to_owned());
    }
    let known = sight.some(&tasks).await?;
    let title = |id: &TaskId| known.get(id).map_or("", |task| task.title.as_str());
    let mut details = Vec::new();
    let goes = |id: &&TaskId| change.created.contains(id) || change.restored.contains(id);
    for id in tasks.iter().filter(goes) {
        let below = check_below(sight, *id).await?;
        details.push(words::deleting(title(id), below.len()));
    }
    for id in tasks.iter().filter(|id| !goes(id)) {
        details.push(words::restoring(title(id)));
    }
    if !change.moved.is_empty() {
        // Somebody may have linked other tasks since.
        let mut besides = Besides::default();
        let moved = change.moved.iter().filter(|id| known.contains_key(id)).copied();
        follow(sight, moved.collect(), rule, &mut besides).await?;
        if besides.reaches_too_far {
            rule = Rule::Ask;
        }
        details.extend(words::following(&besides));
    }
    Ok(Verdict {
        rule,
        back: BTreeSet::new(),
        size: 0,
        tasks: Vec::new(),
        folders: Vec::new(),
        shown: Shown { label: format!("Take back: {}", change.label), details },
    })
}

pub(super) fn own_change(sight: &Sight, id: ChangeId) -> Said<Change> {
    let mut changes = sight.host.changes_of(sight.client.id).into_iter();
    changes.find(|change| change.id == id).ok_or_else(|| format!("You made no change {}.", id.0))
}

fn rule_for(sight: &Sight, kinds: &BTreeSet<Kind>) -> Said<Rule> {
    sight.access().rule_for(kinds).map_err(|kind| {
        format!(
            "The user does not allow this. You may not change this: {}. Only the user can allow \
             it, in the preferences of Shrike, under Agents.",
            kind.title()
        )
    })
}

fn check_room(sight: &Sight, size: u32) -> Said<()> {
    match sight.host.room(&sight.client) {
        Some(room) if size > room => Err(format!(
            "The user has set a limit for changes in an hour. {room} are left, and this would \
             be {size}. Do less, or wait."
        )),
        _ => Ok(()),
    }
}

fn kinds_of(sight: &Sight, known: &Known, edit: &Edit) -> Said<Vec<Kind>> {
    let mut kinds = vec![Kind::of(edit)];
    if !mentions(sight, known, edit)?.is_empty() {
        kinds.push(Kind::Mentions);
    }
    if let Edit::CreateTask(new) = edit
        && new.assignees.iter().any(|id| Some(*id) != sight.catalog.me)
    {
        // They are told about it like about any other task.
        kinds.push(Kind::People);
    }
    Ok(kinds)
}

/// The kinds of the edit that takes this one back.
fn kinds_back(sight: &Sight, known: &Known, edit: &Edit) -> Said<Vec<Kind>> {
    // A text that comes back can mention people once more.
    let (old, new) = match edit {
        Edit::CreateTask(_) | Edit::CreateFolder(_) => return Ok(vec![Kind::Delete]),
        Edit::SetDescription(task, new) => {
            (known.descriptions.get(task).ok_or_else(unclear)?.as_str(), new.as_str())
        }
        Edit::ChangeComment { comment, markup } => {
            (known.comments.get(comment).ok_or_else(unclear)?.1.markup.as_str(), markup.as_str())
        }
        Edit::DeleteComment(comment) => {
            (known.comments.get(comment).ok_or_else(unclear)?.1.markup.as_str(), "")
        }
        _ => return Ok(vec![Kind::of(edit)]),
    };
    let is_silent = new_mentions(&sight.catalog, old, new).is_empty();
    Ok(if is_silent { vec![Kind::of(edit)] } else { vec![Kind::of(edit), Kind::Mentions] })
}

/// Whom the edit mentions who was not mentioned before.
pub(super) fn mentions(sight: &Sight, known: &Known, edit: &Edit) -> Said<Vec<String>> {
    let (text, before) = match edit {
        Edit::CreateTask(new) => (&new.description, ""),
        Edit::AddComment { markup, .. } => (markup, ""),
        Edit::SetDescription(task, text) => {
            (text, known.descriptions.get(task).ok_or_else(unclear)?.as_str())
        }
        Edit::ChangeComment { comment, markup } => {
            (markup, known.comments.get(comment).ok_or_else(unclear)?.1.markup.as_str())
        }
        _ => return Ok(Vec::new()),
    };
    Ok(new_mentions(&sight.catalog, text, before))
}

/// A mistake in here, not of the agent.
fn unclear() -> String {
    "Shrike cannot tell what this would change, so it is not done.".to_owned()
}

/// The tasks that an edit changes, and the folders that it changes or puts something into.
pub(super) fn touched(known: &Known, edit: &Edit) -> Said<(Vec<TaskId>, Vec<FolderId>)> {
    let link = |id| known.links.get(id).ok_or_else(unclear);
    let comment = |id| known.comments.get(id).ok_or_else(unclear);
    Ok(match edit {
        Edit::CreateTask(new) => {
            (new.parent.into_iter().collect(), new.folder.into_iter().collect())
        }
        Edit::DeleteTask(task)
        | Edit::RestoreTask(task)
        | Edit::SetTitle(task, _)
        | Edit::SetStatus(task, _)
        | Edit::SetImportance(task, _)
        | Edit::SetSchedule(task, _)
        | Edit::SetField(task, ..)
        | Edit::SetDescription(task, _)
        | Edit::AddAssignee(task, _)
        | Edit::RemoveAssignee(task, _)
        | Edit::MoveNextTo { task, .. }
        | Edit::AddComment { task, .. }
        | Edit::AddAttachment { task, .. } => (vec![*task], vec![]),
        Edit::AddFolder(task, folder) | Edit::RemoveFolder(task, folder) => {
            (vec![*task], vec![*folder])
        }
        Edit::AddParent(task, parent) | Edit::RemoveParent(task, parent) => {
            (vec![*task, *parent], vec![])
        }
        Edit::AddLink { predecessor, successor, .. } => (vec![*predecessor, *successor], vec![]),
        Edit::ChangeLink { link: id, .. } | Edit::RemoveLink(id) => {
            let link = link(id)?;
            (vec![link.predecessor, link.successor], vec![])
        }
        Edit::ChangeComment { comment: id, .. } | Edit::DeleteComment(id) => {
            (vec![comment(id)?.0], vec![])
        }
        Edit::CreateFolder(new) => (vec![], vec![new.parent]),
        Edit::RenameFolder(folder, _)
        | Edit::DeleteFolder(folder)
        | Edit::RestoreFolder(folder) => (vec![], vec![*folder]),
    })
}

/// Gives back the tasks and folders that the edits are about.
async fn check_reach(
    sight: &Sight,
    known: &Known,
    edits: &[Edit],
) -> Said<(Vec<TaskId>, Vec<FolderId>)> {
    let (mut tasks, mut folders) = (Vec::new(), Vec::new());
    let (mut back, mut folders_back) = (Vec::new(), Vec::new());
    for edit in edits {
        match edit {
            Edit::RestoreTask(id) => {
                check_restoring(sight, id.0, |change| {
                    let is_deleted = change.deleted.iter().any(|gone| gone.0 == *id);
                    let is_named = change.tasks.contains(id) || change.created.contains(id);
                    match change.is_taken_back {
                        // Taking back that it came back has deleted it again.
                        true => change.restored.contains(id).then_some(false),
                        false => (is_deleted || is_named).then_some(is_deleted),
                    }
                })?;
                back.push(*id);
            }
            Edit::RestoreFolder(id) => {
                check_restoring(sight, id.0, |change| {
                    let is_deleted = change.deleted_folders.iter().any(|gone| gone.0 == *id);
                    let is_named = change.into.contains(id) || change.folders.contains(id);
                    (!change.is_taken_back && (is_deleted || is_named)).then_some(is_deleted)
                })?;
                folders_back.push(*id);
            }
            _ => {
                let (some_tasks, some_folders) = touched(known, edit)?;
                tasks.extend(some_tasks);
                folders.extend(some_folders);
            }
        }
        if let Edit::CreateTask(new) = edit
            && sight.access().change_only_mine
            && !sight.catalog.me.is_some_and(|me| new.assignees.contains(&me))
        {
            return Err(format!(
                "You may only change tasks of the user, so “{}” has to be assigned to them.",
                new.title
            ));
        }
    }
    let reached = sight.within_reach(&tasks).await?;
    for id in &tasks {
        if !reached.contains(id) {
            return Err(match sight.sees_task(*id) {
                true => format!("The user does not let you change task {}.", id.0),
                false => no_task(*id),
            });
        }
    }
    folders.iter().try_for_each(|id| check_folder(sight, *id))?;
    tasks.extend(back);
    folders.extend(folders_back);
    tasks.sort_unstable();
    tasks.dedup();
    folders.sort_unstable();
    folders.dedup();
    Ok((tasks, folders))
}

fn check_folder(sight: &Sight, id: FolderId) -> Said<()> {
    sight.folder(id)?;
    match sight.reached_folders() {
        Some(reached) if !reached.contains(&id) => {
            Err(format!("The user does not let you change folder {}.", id.0))
        }
        _ => Ok(()),
    }
}

/// What was deleted is in no folder that could be looked at, and has no name that the user could be
/// shown. So an agent restores only what it deleted itself, and only with the limits of then.
/// `deletes` says whether a change deleted it, or `None` if it has nothing to do with it.
fn check_restoring(sight: &Sight, id: i64, deletes: impl Fn(&Change) -> Option<bool>) -> Said<()> {
    let reach = sight.access().reach();
    // Latest first. If the agent brought it back since, somebody else has deleted it.
    let mut changes = sight.host.changes_of(sight.client.id).into_iter();
    match changes.find_map(|change| Some((deletes(&change)?, change.reach == reach))) {
        Some((true, true)) => Ok(()),
        _ => Err(format!("You have not deleted {id}, so only the user can restore it.")),
    }
}

/// Subtasks go with their task, so they have to be within reach as well, also those that the agent
/// does not see.
async fn check_below(sight: &Sight, id: TaskId) -> Said<HashSet<TaskId>> {
    if let Some(below) = below(sight, id).await? {
        let reached = sight.within_reach(&below).await?;
        if below.iter().all(|id| reached.contains(id)) {
            return Ok(below.into_iter().collect());
        }
    }
    // Not why, because that would tell what is hidden.
    Err(format!("You may not delete task {}. Ask the user to do it.", id.0))
}

/// `None` if there are too many.
async fn below(sight: &Sight, id: TaskId) -> Said<Option<Vec<TaskId>>> {
    let mut seen = HashSet::from([id]);
    let mut open = vec![id];
    let mut found = Vec::new();
    while let Some(id) = open.pop() {
        let detail = sight.backend().detail(id).await.map_err(|error| sorry(&error))?;
        for subtask in detail.subtasks {
            if seen.insert(subtask.id) {
                found.push(subtask.id);
                open.push(subtask.id);
            }
        }
        if found.len() > MOST_BELOW {
            return Ok(None);
        }
    }
    Ok(Some(found))
}

/// Finds the tasks that wait for one of those in `open`, whose dates change, also those that the
/// agent does not see. Wrike moves them by as many working days, and the ones that wait for them.
async fn follow(
    sight: &Sight,
    mut open: Vec<TaskId>,
    rule: Rule,
    besides: &mut Besides,
) -> Said<()> {
    let access = sight.access();
    let has_limits =
        sight.is_limited() || access.change_folders.is_some() || access.change_only_mine;
    if rule == Rule::Allow && !has_limits {
        return Ok(());
    }
    let mut seen: HashSet<TaskId> = open.iter().copied().collect();
    let mut found = Vec::new();
    while let Some(id) = open.pop() {
        let detail = sight.backend().detail(id).await.map_err(|error| sorry(&error))?;
        for (link, other) in detail.links {
            if link.predecessor == id && seen.insert(other.id) {
                open.push(other.id);
                found.push(other);
            }
        }
        if found.len() > MOST_BELOW {
            break;
        }
    }
    let ids: Vec<TaskId> = found.iter().map(|task| task.id).collect();
    let reached = sight.within_reach(&ids).await?;
    besides.reaches_too_far = ids.iter().any(|id| !reached.contains(id));
    besides.followers = found.into_iter().map(|task| task.title).collect();
    Ok(())
}

/// Changed tasks count once, everything that is new or gone counts each time.
fn size(edits: &[Edit], besides: &Besides) -> u32 {
    let mut tasks: HashSet<TaskId> = besides.below.values().flatten().copied().collect();
    let mut others = 0_usize;
    for edit in edits {
        match edit.task() {
            Some(task) if !matches!(Kind::of(edit), Kind::Comments | Kind::Files) => {
                tasks.insert(task);
            }
            _ => others += 1,
        }
    }
    u32::try_from(tasks.len() + others).unwrap_or(u32::MAX)
}
