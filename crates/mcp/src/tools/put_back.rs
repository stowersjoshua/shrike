//! Makes edits out of a snapshot, so that tasks and folders are again as they were then.
//!
//! These are edits like any other: the rules for the agent hold, and the user can take them back.

mod around;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use model::{Edit, FieldValue, FolderId, Scope, Task, TaskDetail, TaskId, limits, replay};
use serde_json::Value;

use self::around::{Others, put_back_links, put_back_places, remove_links};
use super::Said;
use super::args::Args;
use super::both::{Both, Looked, PARTS, Part, can_change};
use super::draft::Draft;
use super::gate::MOST_BELOW;
use super::places::{Place, below};
use super::sight::{Sight, sorry};
use super::tasks::MOST;
use super::text::new_mentions;
use crate::access::{Kind, Rule};
use crate::book;

pub(super) async fn put_back(draft: &mut Draft<'_>, mut args: Args) -> Said<()> {
    let now = draft.sight;
    let past = now.past(args.needed_id("snapshot")?).await?;
    let mut ids = args.ids("ids")?;
    ids.sort_unstable();
    ids.dedup();
    let folders: BTreeSet<FolderId> = args.ids("folders")?.into_iter().map(FolderId).collect();
    let parts = args.texts("parts")?;
    let versions = read_versions(&mut args)?;
    args.done()?;
    if ids.is_empty() && folders.is_empty() {
        return Err("Give ids of tasks, or folders, to put back.".to_owned());
    }
    if ids.len() + folders.len() > MOST {
        return Err(format!("Put back at most {MOST} tasks and folders at once."));
    }
    if !now.was_synced().await? {
        let why = "Shrike does not have everything yet. Wait until its first synchronization is \
                   over.";
        return Err(why.to_owned());
    }
    let parts = read_parts(draft, &parts)?;
    let both = Both::new(&past, now);
    put_back_folders(draft, &both, folders).await?;

    let ids: Vec<TaskId> = ids.into_iter().map(TaskId).collect();
    let then = past.some(&ids).await?;
    if let Some(id) = ids.iter().find(|id| !then.contains_key(id)) {
        return Err(format!("There is no task {} that you may see in this snapshot.", id.0));
    }
    let present = both.present(&then).await?;
    let lost: Vec<Task> =
        ids.iter().filter(|id| !present.contains_key(id)).map(|id| then[id].clone()).collect();
    draft.known.taken = past.taken();
    restore(draft, &both, lost).await?;

    let there: Vec<TaskId> = ids.into_iter().filter(|id| present.contains_key(id)).collect();
    let mut pairs = Vec::new();
    for id in there {
        let (then, now) = (past.detail(id).await?, draft.detail(id).await?);
        let looked = both.look(&then, &now).await?;
        let (different, is_unread) = both.differences(&then, &now, &looked);
        if is_unread && parts.contains(&Part::Description) {
            draft.known.notes.push(format!(
                "{}: its description is not known then or now, so it stays as it is.",
                about(&now.task)
            ));
        }
        let parts = different.into_iter().filter(|part| parts.contains(part)).collect();
        pairs.push(Pair { then, now, looked, parts });
    }
    let others = Others::of(draft, &both, &pairs).await?;
    // Links that are wrong go first, because they could move dates or close a circle. Those that
    // are missing come last, because they need the dates.
    let web = remove_links(draft, &both, &pairs, &others)?;
    for pair in &pairs {
        for part in &pair.parts {
            let version = versions.get(&pair.id());
            put_back_part(draft, &both, *part, pair, version)?;
        }
    }
    put_back_places(draft, &both, &pairs, &others).await?;
    put_back_links(draft, &both, &pairs, &others, web).await
}

/// A task on both sides, and what to put back.
struct Pair {
    then: TaskDetail,
    now: TaskDetail,
    looked: Looked,
    parts: Vec<Part>,
}

impl Pair {
    fn id(&self) -> TaskId {
        self.now.task.id
    }

    fn has(&self, part: Part) -> bool {
        self.parts.contains(&part)
    }
}

/// The versions of the descriptions that the agent has seen, by the ids of the tasks.
fn read_versions(args: &mut Args) -> Said<HashMap<TaskId, String>> {
    let what = "an object with the description_version of each task by its id";
    let wrong = args.wrong("description_versions", what);
    let Some(mut versions) = args.object("description_versions")? else {
        return Ok(HashMap::new());
    };
    let read = |(id, version): (String, Value)| {
        Some((TaskId(id.trim().parse().ok()?), version.as_str()?.to_owned()))
    };
    versions.rest().into_iter().map(|one| read(one).ok_or_else(|| wrong.clone())).collect()
}

/// Without a choice, all that the agent may change.
fn read_parts(draft: &mut Draft<'_>, wanted: &[String]) -> Said<Vec<Part>> {
    let may = |part: Part| draft.sight.access().rule(part.kind()) != Rule::Never;
    if wanted.is_empty() {
        let (may, may_not): (Vec<_>, Vec<_>) = PARTS.into_iter().partition(|(_, part)| may(*part));
        if !may_not.is_empty() {
            let names: Vec<&str> = may_not.into_iter().map(|(name, _)| name).collect();
            let names = names.join(", ");
            draft.known.notes.push(format!("You may not change these, so they stay: {names}."));
        }
        return Ok(may.into_iter().map(|(_, part)| part).collect());
    }
    let read = |name: &String| {
        let part = PARTS.into_iter().find(|(known, _)| known == name);
        part.map(|(_, part)| part).ok_or_else(|| {
            let names: Vec<&str> = PARTS.iter().map(|(name, _)| *name).collect();
            format!("There is no part “{name}”. There are {}.", names.join(", "))
        })
    };
    wanted.iter().map(read).collect()
}

fn about(task: &Task) -> String {
    format!("Task {} “{}”", task.id.0, task.title)
}

async fn put_back_folders(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    folders: BTreeSet<FolderId>,
) -> Said<()> {
    let (then, now) = (both.then, both.now);
    let mut lost = Vec::new();
    for id in folders {
        let title = match then.catalog.folders.get(&id) {
            Some(folder) if then.sees_folder(id) => folder.title.clone(),
            _ => return Err(format!("There is no folder {} that you may see in it.", id.0)),
        };
        let Some(folder) = now.catalog.folders.get(&id) else {
            lost.push((id, title));
            continue;
        };
        if both.is_moved(id) {
            draft.known.notes.push(format!(
                "Folder {} “{title}” is in another place than then. Shrike cannot move folders, so \
                 only the user can do that, in Wrike.",
                id.0
            ));
        }
        if folder.title != title {
            let edit = Edit::RenameFolder(id, title);
            match replay::check_folder(&now.catalog, &edit, 0) {
                Ok(()) => draft.push(edit)?,
                Err(error) => {
                    let why = sorry(&error);
                    draft.known.notes.push(format!("Folder {} keeps its name. {why}", id.0));
                }
            }
        }
    }
    restore_folders(draft, both, lost).await
}

async fn restore_folders(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    lost: Vec<(FolderId, String)>,
) -> Said<()> {
    let (then, now) = (both.then, both.now);
    let ids = lost.iter().map(|(id, _)| *id).collect();
    let in_bin = now.backend().in_bin(Vec::new(), ids).await.map_err(|error| sorry(&error))?;
    let mut open = Vec::new();
    for (id, title) in lost {
        let Some(missing) = in_bin.folders.get(&id) else {
            draft.known.notes.push(format!(
                "Folder {} “{title}” is not there any more, and not in the recycle bin either. \
                 create_folder makes a new one.",
                id.0
            ));
            continue;
        };
        if now.reached_folders().is_some()
            && !then.reached_folders().is_some_and(|reached| reached.contains(&id))
        {
            return Err(format!("The user does not let you change folder {}.", id.0));
        }
        open.push((id, title, missing));
    }
    // One that is in another has to wait for it. It comes back to where it was last, which can be
    // somewhere else than in the snapshot.
    loop {
        let comes_back = |id: &FolderId| draft.known.was_there_folders.contains_key(id);
        let next = open
            .iter()
            .position(|(.., missing)| missing.is_empty() || missing.iter().any(comes_back));
        let Some(next) = next else { break };
        let (id, title, _) = open.remove(next);
        let inside = then.backend().tasks(Scope::Folder(id)).await;
        let inside = inside.map_err(|error| sorry(&error))?.tasks;
        let Some(along) =
            come_along(draft, both, inside.iter().map(|task| task.id).collect()).await?
        else {
            draft.known.notes.push(format!("Folder {} “{title}” {STAYS}.", id.0));
            continue;
        };
        draft.known.gone_folders.insert(id, title);
        draft.known.was_there_folders.insert(id, along);
        draft.push(Edit::RestoreFolder(id))?;
    }
    for (id, title, _) in open {
        draft.known.notes.push(format!(
            "Folder {} “{title}” stays in the recycle bin, because the folder that it was in last \
             is not there. Put that back as well.",
            id.0
        ));
    }
    Ok(())
}

/// Not why, because that would tell what is hidden.
const STAYS: &str = "stays in the recycle bin, because you may not restore everything that comes \
                     back with it. Ask the user to do it";

/// Those of the tasks that come back with what they were in or below. `None` if the agent may not
/// restore all of them, or if there are too many.
async fn come_along(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    all: Vec<TaskId>,
) -> Said<Option<HashSet<TaskId>>> {
    let places = both.places.of(&all).await?;
    // Others have been moved out in time, or are gone for good.
    let along: Vec<TaskId> =
        all.into_iter().filter(|id| matches!(places[id], Place::Deleted(_))).collect();
    if along.len() > MOST_BELOW {
        return Ok(None);
    }
    let reached = both.then.within_reach(&along).await?;
    if !along.iter().all(|id| reached.contains(id)) {
        return Ok(None);
    }
    let known = both.then.some(&along).await?;
    draft.known.gone.extend(known.into_iter().map(|(id, task)| (id, task.title)));
    Ok(Some(along.into_iter().collect()))
}

/// Brings tasks back from the recycle bin. How they are then shows only afterward.
async fn restore(draft: &mut Draft<'_>, both: &Both<'_>, lost: Vec<Task>) -> Said<()> {
    let ids: Vec<TaskId> = lost.iter().map(|task| task.id).collect();
    let places = both.places.of(&ids).await?;
    let reached = both.then.within_reach(&ids).await?;
    // What has to be restored, and for which of the tasks.
    let mut tops: BTreeMap<TaskId, Vec<Task>> = BTreeMap::new();
    for task in lost {
        let why = match places.get(&task.id) {
            Some(Place::Deleted(_)) if !reached.contains(&task.id) => {
                return Err(format!("The user does not let you change task {}.", task.id.0));
            }
            Some(Place::Deleted(top)) => {
                tops.entry(*top).or_default().push(task);
                continue;
            }
            Some(Place::LeftOut) => {
                "is in a space that is not kept on this computer, so it is not known what became \
                 of it"
            }
            _ if both.may_have_left() => {
                "is not there any more, and not in the recycle bin either. It may have been moved \
                 into a space that is not kept on this computer, so ask the user to look for it in \
                 Wrike before you make a new one"
            }
            _ => {
                "is not there any more, and not in the recycle bin either. It may have been deleted \
                 for good, or is not shared with the user any more. If it is needed, read it with \
                 get_tasks from the snapshot and make a new one with create_tasks"
            }
        };
        draft.known.notes.push(format!("{} {why}.", about(&task)));
    }
    let ids: Vec<TaskId> = tops.keys().copied().collect();
    let reached = both.then.within_reach(&ids).await?;
    let mut tasks = both.then.some(&ids).await?;
    let mut has_restored = false;
    for (id, asked) in tops {
        let top = tasks.remove(&id).filter(|_| reached.contains(&id));
        let below = match &top {
            Some(_) => below(both.then.backend(), id, MOST_BELOW).await?,
            None => None,
        };
        let along = match below {
            Some(below) => come_along(draft, both, below).await?,
            None => None,
        };
        let (Some(task), Some(along)) = (top, along) else {
            let is_newer = !both.now.is_limited() && !both.places.was_there(id).await?;
            for task in asked {
                let why = match is_newer {
                    true => format!(
                        "was deleted with task {}, which it was below. That is not in this \
                         snapshot. If you deleted it, bring it back with restore_tasks, otherwise \
                         ask the user to do it",
                        id.0
                    ),
                    false => STAYS.to_owned(),
                };
                draft.known.notes.push(format!("{} {why}.", about(&task)));
            }
            continue;
        };
        note_missing_place(draft, both, &task).await?;
        draft.known.gone.insert(id, task.title);
        draft.known.was_there.insert(id, along);
        draft.push(Edit::RestoreTask(id))?;
        has_restored = true;
    }
    if has_restored {
        draft.known.notes.push(
            "Tasks came back from the recycle bin, with their subtasks but without their links. \
             Use compare_snapshot and put_back once more for what else is different in them."
                .to_owned(),
        );
    }
    Ok(())
}

/// A task that comes back into a folder that is not there is in no view.
async fn note_missing_place(draft: &mut Draft<'_>, both: &Both<'_>, task: &Task) -> Said<()> {
    let is_there = |id: &FolderId| {
        both.now.catalog.folders.contains_key(id) || draft.known.was_there_folders.contains_key(id)
    };
    if task.folders.iter().any(is_there) || (task.folders.is_empty() && task.parents.is_empty()) {
        return Ok(());
    }
    let comes_back = task.parents.iter().any(|id| draft.known.was_there.contains_key(id));
    if comes_back || !both.placed(&task.parents).await?.is_empty() {
        return Ok(());
    }
    let folders =
        task.folders.iter().map(|id| format!("folder {} “{}”", id.0, both.then.path(*id)));
    let parents = task.parents.iter().map(|id| format!("task {}", id.0));
    let what = format!(
        "where it was is not there, so nobody sees it: {}. Put that back as well, and then this \
         task once more",
        folders.chain(parents).collect::<Vec<_>>().join(", ")
    );
    note(draft, task, &what);
    Ok(())
}

fn put_back_part(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    part: Part,
    pair: &Pair,
    version: Option<&String>,
) -> Said<()> {
    let (id, then, now) = (pair.id(), &pair.then, &pair.now);
    let (before, after) = (&then.task, &now.task);
    let catalog = &both.now.catalog;
    match part {
        Part::Title => draft.push(Edit::SetTitle(id, before.title.clone()))?,
        Part::Status => match catalog.statuses.get(&before.status) {
            Some(status) if !status.hidden => {
                draft.push(Edit::SetStatus(id, before.status))?;
            }
            _ => note(draft, after, "its status of then cannot be chosen any more"),
        },
        Part::Dates => match limits::passed(&before.schedule) {
            None => draft.push(Edit::SetSchedule(id, before.schedule))?,
            Some(limit) => note(draft, after, &format!("its dates stay. {limit}")),
        },
        Part::Importance => draft.push(Edit::SetImportance(id, before.importance))?,
        Part::Assignees => {
            for person in before.assignees.iter().filter(|p| !after.assignees.contains(p)) {
                match catalog.contacts.get(person) {
                    Some(known) if known.active => draft.push(Edit::AddAssignee(id, *person))?,
                    _ => note(draft, after, "somebody who was assigned has left"),
                }
            }
            for person in after.assignees.iter().filter(|p| !before.assignees.contains(p)) {
                draft.push(Edit::RemoveAssignee(id, *person))?;
            }
        }
        Part::Fields => {
            for field in both.fields(before, after) {
                let value = before.fields.get(&field);
                match why_not(both.now, field, value, after.fields.get(&field)) {
                    None => draft.push(Edit::SetField(id, field, value.cloned()))?,
                    Some(why) => {
                        let known = both.then.field(field).or_else(|| both.now.field(field));
                        let name = known.map_or("", |field| field.title.as_str());
                        note(
                            draft,
                            after,
                            &format!("the custom field “{name}” stays, because {why}"),
                        );
                    }
                }
            }
        }
        Part::Description => {
            // A colleague may have written something else since the agent looked.
            let is_seen = now.description.is_empty()
                || version.is_some_and(|version| *version == book::version(&now.description));
            let may_mention = both.now.access().rule(Kind::Mentions) != Rule::Never;
            if !is_seen {
                note(
                    draft,
                    after,
                    "its description stays. To replace it, look at how it is now, and give the \
                     description_version of that in description_versions",
                );
            } else if !may_mention
                && !new_mentions(catalog, &then.description, &now.description).is_empty()
            {
                let why = "its description of then mentions people, and you may not do that";
                note(draft, after, why);
            } else {
                draft.push(Edit::SetDescription(id, then.description.clone()))?;
            }
        }
        // These need more than one task.
        Part::Folders | Part::Parents | Part::Links => {}
    }
    Ok(())
}

fn note(draft: &mut Draft<'_>, task: &Task, what: &str) {
    draft.known.notes.push(format!("{}: {what}.", about(task)));
}

/// Why a value of a custom field cannot come back.
fn why_not(
    now: &Sight,
    field: model::FieldId,
    then: Option<&FieldValue>,
    is: Option<&FieldValue>,
) -> Option<&'static str> {
    use model::FieldKind::{Dropdown, MultiSelect};
    let Some(field) = now.field(field) else { return Some("it does not exist any more") };
    if !can_change(field) || matches!(is, Some(FieldValue::Raw(_))) {
        return Some("it can only be changed in Wrike");
    }
    match (then, &field.kind) {
        (Some(FieldValue::Raw(_)), _) => Some("Shrike could not read its value"),
        (Some(FieldValue::Choice(choice)), Dropdown { options, allow_other: false })
            if !options.iter().any(|option| option.value == *choice) =>
        {
            Some("its option does not exist any more")
        }
        (Some(FieldValue::Choices(choices)), MultiSelect { options })
            if !choices.iter().all(|choice| options.iter().any(|o| o.value == *choice)) =>
        {
            Some("one of its options does not exist any more")
        }
        (Some(FieldValue::Contacts(people)), _)
            if !people.iter().all(|id| now.catalog.contacts.get(id).is_some_and(|p| p.active)) =>
        {
            Some("somebody in it has left")
        }
        _ => None,
    }
}
