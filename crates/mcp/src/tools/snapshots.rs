//! What agents get to know about snapshots: which there are, and what has changed since one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use markup::Document;
use model::dates_input::format_duration;
use model::{FolderId, Link, Schedule, TakenBy, Task, TaskDetail, TaskId};
use serde_json::{Map, Value, json};

use super::args::Args;
use super::both::{Both, Looked, Part};
use super::places::Place;
use super::show::{IMPORTANCE, LINK_KINDS, USUAL_COLUMNS, Writer, compact, read_folder, word};
use super::sight::{Found, Sight, sorry};
use super::{Said, fit};
use crate::book;

/// Bytes of a description in a comparison. Whoever needs more reads the task.
const EXCERPT: usize = 1500;
/// Ids of tasks that nothing can be said about.
const UNKNOWN: usize = 100;

const KINDS: [&str; 4] = ["deleted", "gone", "changed", "added"];

pub(super) async fn list_snapshots(sight: &Sight, args: Args) -> Said<Value> {
    args.done()?;
    let all = sight.backend().snapshots().await.map_err(|error| sorry(&error))?;
    let writer = Writer::new(sight);
    let rows = all.into_iter().map(|one| {
        let by = match one.by {
            TakenBy::User => "the user",
            TakenBy::Agent => "an agent",
            TakenBy::Itself => "Shrike",
        };
        // Whoever wrote it did not think of what this agent may see.
        let is_shown = !sight.is_limited() || one.by == TakenBy::Itself;
        compact(json!({
            "snapshot": one.id.0,
            "at": writer.time(one.taken),
            "taken_by": by,
            "label": is_shown.then_some(one.label),
        }))
    });
    let (rows, _) = fit(rows.collect());
    Ok(json!({ "snapshots": rows }))
}

pub(super) async fn take_snapshot(sight: &Sight, mut args: Args) -> Said<Value> {
    let label = args.text("label")?.unwrap_or_default();
    args.done()?;
    if !sight.was_synced().await? {
        return Err(
            "Shrike does not have everything yet. Wait until its first synchronization is \
                    over."
                .to_owned(),
        );
    }
    let label: String = label.trim().chars().take(200).collect();
    let taken = sight.backend().take_snapshot(label, TakenBy::Agent).await;
    let taken = taken.map_err(|error| sorry(&error))?;
    sight.host.tell();
    Ok(json!({ "snapshot": taken.id.0, "at": Writer::new(sight).time(taken.taken) }))
}

/// Tasks and links of both sides, with what was found on one side only looked up on the other.
struct Sides {
    then: HashMap<TaskId, Task>,
    now: HashMap<TaskId, Task>,
    /// Those with other links, as far as the lists of links tell.
    relinked: HashSet<TaskId>,
}

pub(super) async fn compare_snapshot(sight: &Sight, mut args: Args) -> Said<Value> {
    let past = sight.past(args.needed_id("snapshot")?).await?;
    let both = Both::new(&past, sight);
    let ids: BTreeSet<TaskId> = args.ids("ids")?.into_iter().map(TaskId).collect();
    let folder = args.take("folder");
    let kinds = args.texts("only")?;
    if let Some(wrong) = kinds.iter().find(|kind| !KINDS.contains(&kind.as_str())) {
        return Err(format!("only cannot be “{wrong}”. There are {}.", KINDS.join(", ")));
    }
    let offset = args.count("offset", 0, usize::MAX)?;
    let limit = args.count("limit", 50, 500)?;
    args.done()?;
    // It can have another name by now, or be there on one side only.
    let folder = folder.map(|value| {
        read_folder(sight, &value).or_else(|why| read_folder(&past, &value).map_err(|_| why))
    });
    let folder = folder.transpose()?;

    let sides = gather(&both, &ids, folder).await?;
    let mut rows: Vec<(usize, TaskId, Value)> = Vec::new();
    let (mut then_writer, mut now_writer) = (Writer::new(&past), Writer::new(sight));
    let (mut left_out, mut unread) = (Vec::new(), Vec::new());

    let lost = sides.then.values().filter(|task| !sides.now.contains_key(&task.id));
    let lost: Vec<Task> = lost.cloned().collect();
    let lost_ids: Vec<TaskId> = lost.iter().map(|task| task.id).collect();
    let places = both.places.of(&lost_ids).await?;
    for task in &lost {
        let (kind, top) = match places.get(&task.id) {
            Some(Place::Deleted(top)) => {
                (0, Some(*top).filter(|top| *top != task.id && past.sees_task(*top)))
            }
            Some(Place::LeftOut) => {
                left_out.push(task.id);
                continue;
            }
            _ => (1, None),
        };
        let mut row = then_writer.task(task, &USUAL_COLUMNS, &[]);
        row["is"] = json!(KINDS[kind]);
        if let Some(top) = top {
            row["with"] = json!(top.0);
        }
        rows.push((kind, task.id, row));
    }
    for task in sides.now.values().filter(|task| !sides.then.contains_key(&task.id)) {
        if was_left_out(&both, task, &sides.now).await? {
            left_out.push(task.id);
            continue;
        }
        let mut row = now_writer.task(task, &USUAL_COLUMNS, &[]);
        row["is"] = json!(KINDS[3]);
        if past.taken().is_some_and(|taken| task.created < taken) {
            row["older_than_snapshot"] = json!(true);
        }
        rows.push((3, task.id, row));
    }
    let candidates: Vec<TaskId> = sides
        .then
        .iter()
        .filter_map(|(id, then)| Some((id, then, sides.now.get(id)?)))
        .filter(|(id, then, now)| !Both::is_same_row(then, now) || sides.relinked.contains(id))
        .map(|(id, ..)| *id)
        .collect();
    for id in candidates {
        let (then, now) = (past.detail(id).await?, sight.detail(id).await?);
        let looked = both.look(&then, &now).await?;
        let (parts, is_unread) = both.differences(&then, &now, &looked);
        if is_unread {
            unread.push(id);
        }
        let (mut was, mut is) =
            values(&both, &then_writer, &now_writer, &parts, (&then, &now, &looked));
        lost_things(sight, &then.task, &now.task, &mut was, &mut is);
        if !was.is_empty() {
            let title = &now.task.title;
            let row = json!({ "id": id.0, "title": title, "is": "changed", "was": was, "now": is });
            rows.push((2, id, row));
        }
    }

    rows.retain(|(kind, ..)| kinds.is_empty() || kinds.iter().any(|one| one == KINDS[*kind]));
    rows.sort_by_key(|(kind, id, _)| (*kind, *id));
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for (kind, ..) in &rows {
        *count.entry(KINDS[*kind]).or_default() += 1;
    }
    let total = rows.len();
    let page = rows.into_iter().skip(offset).take(limit).map(|(_, _, row)| row);
    let (rows, _) = fit(page.collect());
    let next = offset.saturating_add(rows.len());
    let next = Some(next).filter(|next| *next < total && !rows.is_empty());
    let folders = (offset == 0 && ids.is_empty()).then(|| folders(&both, folder));
    let folders = match folders {
        Some(folders) => Some(with_bin(sight, folders).await?),
        None => None,
    };
    Ok(compact(json!({
        "taken": past.taken().map(|at| now_writer.time(at)),
        "total": total,
        "count": count,
        "tasks": rows,
        "next_offset": next,
        "changed_folders": folders,
        "gone_means": (count.contains_key(KINDS[1]) && both.may_have_left()).then_some(
            "Deleted for good, not shared with the user any more, or moved into a space that is \
             not kept on this computer. Shrike cannot tell, so ask the user before you make \
             these anew.",
        ),
        "not_known": compact(json!({
            "descriptions": some_ids(unread),
            "not_kept_on_this_computer": some_ids(left_out),
        })),
        "folders": merged(then_writer.folders(), now_writer.folders()),
    })))
}

/// Whether a task that is only there now was in a space that was not kept on this computer then.
/// Without a folder of its own, it is where the tasks above it are.
async fn was_left_out(both: &Both<'_>, task: &Task, now: &HashMap<TaskId, Task>) -> Said<bool> {
    let was_out =
        |id: &FolderId| both.then.catalog.folders.contains_key(id) && both.then.is_left_out(*id);
    let mut seen = HashSet::from([task.id]);
    let mut open = vec![task.clone()];
    let mut is_somewhere = false;
    while let Some(task) = open.pop() {
        if !task.folders.is_empty() {
            is_somewhere = true;
            if !task.folders.iter().all(was_out) {
                return Ok(false);
            }
            continue;
        }
        let above = task.parents.iter().copied().filter(|id| seen.insert(*id));
        let (known, unknown): (Vec<TaskId>, Vec<TaskId>) =
            above.partition(|id| now.contains_key(id));
        open.extend(known.iter().filter_map(|id| now.get(id)).cloned());
        open.extend(both.now.some(&unknown).await?.into_values());
    }
    Ok(is_somewhere)
}

fn some_ids(mut ids: Vec<TaskId>) -> Value {
    ids.sort_unstable();
    let all = ids.len();
    let mut some: Vec<Value> = ids.into_iter().take(UNKNOWN).map(|id| json!(id.0)).collect();
    if all > UNKNOWN {
        some.push(json!(format!("and {} more", all - UNKNOWN)));
    }
    json!(some)
}

fn merged(then: Value, now: Value) -> Value {
    match (then, now) {
        (Value::Object(mut all), Value::Object(now)) => {
            all.extend(now);
            Value::Object(all)
        }
        (_, now) => now,
    }
}

async fn gather(both: &Both<'_>, ids: &BTreeSet<TaskId>, folder: Option<FolderId>) -> Said<Sides> {
    let by_id = |tasks: Vec<Task>| -> HashMap<TaskId, Task> {
        tasks.into_iter().map(|task| (task.id, task)).collect()
    };
    if !ids.is_empty() {
        let ids: Vec<TaskId> = ids.iter().copied().collect();
        let then = both.then.some(&ids).await?;
        let mut now = both.now.some(&ids).await?;
        let placed = both.present(&then).await?;
        now.retain(|id, _| placed.contains_key(id) || !then.contains_key(id));
        if let Some(id) = ids.iter().find(|id| !then.contains_key(id) && !now.contains_key(id)) {
            return Err(format!("There is no task {}, neither then nor now.", id.0));
        }
        // All of them are looked at in detail.
        return Ok(Sides { relinked: then.keys().copied().collect(), then, now });
    }
    let look = async |sight: &Sight| match folder {
        Some(folder) if !sight.sees_folder(folder) => Ok(Found::default()),
        folder => sight.tasks(folder).await,
    };
    let (then, now) = (look(both.then).await?, look(both.now).await?);
    let mut relinked = HashSet::new();
    let links = |found: &Found| -> HashSet<(TaskId, TaskId, model::LinkKind, i64)> {
        let key = |link: &Link| (link.predecessor, link.successor, link.kind, link.lag);
        found.links.iter().map(key).collect()
    };
    for (first, second, ..) in links(&then).symmetric_difference(&links(&now)) {
        relinked.extend([*first, *second]);
    }
    let (mut then, mut now) = (by_id(then.tasks), by_id(now.tasks));
    // What is on one side only may just be somewhere else on the other.
    let only = |one: &HashMap<TaskId, Task>, other: &HashMap<TaskId, Task>| -> Vec<TaskId> {
        one.keys().filter(|id| !other.contains_key(id)).copied().collect()
    };
    let moved: HashMap<TaskId, Task> = only(&then, &now)
        .into_iter()
        .filter_map(|id| then.get(&id).map(|task| (id, task.clone())))
        .collect();
    let elsewhere = both.present(&moved).await?;
    let before = both.then.some(&only(&now, &then)).await?;
    // Their links were not in the lists.
    relinked.extend(elsewhere.keys().chain(before.keys()));
    now.extend(elsewhere);
    then.extend(before);
    // What was deleted with the task above it can still be in a list.
    let is_doubtful =
        |task: &&Task| !task.folders.iter().any(|id| both.now.catalog.folders.contains_key(id));
    let doubtful: Vec<TaskId> = now.values().filter(is_doubtful).map(|task| task.id).collect();
    let placed = both.placed(&doubtful).await?;
    for id in doubtful.iter().filter(|id| !placed.contains_key(id)) {
        now.remove(id);
    }
    // Rows can still name places that are gone.
    let is_out_of_place = |task: &Task| {
        task.parents.iter().any(|id| then.contains_key(id) && !now.contains_key(id))
            || task.folders.iter().any(|id| !both.now.catalog.folders.contains_key(id))
    };
    relinked.extend(now.values().filter(|task| is_out_of_place(task)).map(|task| task.id));
    Ok(Sides { then, now, relinked })
}

/// What a comparison shows of each part that is different, on both sides.
fn values(
    both: &Both<'_>,
    then_writer: &Writer<'_>,
    now_writer: &Writer<'_>,
    parts: &[Part],
    (then, now, looked): (&TaskDetail, &TaskDetail, &Looked),
) -> (Map<String, Value>, Map<String, Value>) {
    let (mut was, mut is) = (Map::new(), Map::new());
    let (before, after) = (&then.task, &now.task);
    let mut add = |name: &str, then: Value, now: Value| {
        was.insert(name.to_owned(), then);
        is.insert(name.to_owned(), now);
    };
    for part in parts {
        match part {
            Part::Title => add("title", json!(before.title), json!(after.title)),
            Part::Status => add(
                "status",
                json!(then_writer.status(before.status)),
                json!(now_writer.status(after.status)),
            ),
            Part::Dates => add("dates", dates(&before.schedule), dates(&after.schedule)),
            Part::Importance => add(
                "importance",
                json!(word(&IMPORTANCE, before.importance)),
                json!(word(&IMPORTANCE, after.importance)),
            ),
            Part::Assignees => {
                let names = |writer: &Writer<'_>, task: &Task| {
                    let names = task.assignees.iter().map(|id| writer.person(*id));
                    json!(names.collect::<Vec<_>>())
                };
                add("assignees", names(then_writer, before), names(now_writer, after));
            }
            Part::Fields => {
                let fields = both.fields(before, after);
                let write = |writer: &Writer<'_>, task: &Task| {
                    let fields = fields.iter().map(|id| {
                        let value = task.fields.get(id).map_or(Value::Null, |v| writer.value(v));
                        (writer.field_name(*id), value)
                    });
                    Value::Object(fields.collect())
                };
                add("fields", write(then_writer, before), write(now_writer, after));
            }
            Part::Folders => {
                let paths = |sight: &Sight, task: &Task| {
                    let seen = task.folders.iter().filter(|id| sight.sees_folder(**id));
                    json!(seen.map(|id| sight.path(*id)).collect::<Vec<_>>())
                };
                add("folders", paths(both.then, before), paths(both.now, after));
            }
            Part::Parents => {
                let few = |detail: &TaskDetail| {
                    let parents = detail.parents.iter();
                    let parents =
                        parents.map(|task| json!({ "id": task.id.0, "title": task.title }));
                    json!(parents.collect::<Vec<_>>())
                };
                add("parents", few(then), few(now));
            }
            Part::Description => {
                add("description", excerpt(&then.description).0, excerpt(&now.description).0);
            }
            Part::Links => {
                let links = both.links(then, now, looked);
                let old = links.lost.iter().chain(links.changed.iter().map(|(old, _)| old));
                let new = links.new.iter().chain(links.changed.iter().map(|(_, new)| new));
                add("links", old.map(link).collect(), new.map(link).collect());
            }
        }
    }
    if parts.contains(&Part::Description) && !excerpt(&now.description).1 {
        // For put_back. Whoever has not seen all of it has to read it first.
        is.insert("description_version".to_owned(), json!(book::version(&now.description)));
    }
    (was, is)
}

/// Comments and files cannot be put back, but somebody should hear of it.
fn lost_things(
    sight: &Sight,
    then: &Task,
    now: &Task,
    was: &mut Map<String, Value>,
    is: &mut Map<String, Value>,
) {
    let access = sight.access();
    for (name, is_seen, before, after) in [
        ("number_of_comments", access.comments, then.comment_count, now.comment_count),
        ("number_of_files", access.files, then.attachment_count, now.attachment_count),
    ] {
        if is_seen && after < before {
            was.insert(name.to_owned(), json!(before));
            is.insert(name.to_owned(), json!(after));
        }
    }
}

fn link(link: &Link) -> Value {
    compact(json!({
        "first": link.predecessor.0,
        "then": link.successor.0,
        "kind": word(&LINK_KINDS, link.kind),
        "lag": Some(link.lag).filter(|lag| *lag != 0).map(format_duration),
    }))
}

fn dates(schedule: &Schedule) -> Value {
    if matches!(schedule, Schedule::Backlog { duration: None }) {
        return json!("none");
    }
    let on_weekends = matches!(schedule, Schedule::Planned { work_on_weekends: true, .. });
    compact(json!({
        "start": schedule.start().map(|day| day.to_string()),
        "due": schedule.due().map(|day| day.to_string()),
        "duration": schedule.duration().map(format_duration),
        "milestone": schedule.is_milestone().then_some(true),
        "work_on_weekends": on_weekends.then_some(true),
    }))
}

/// The beginning, and whether there is more.
fn excerpt(markup: &str) -> (Value, bool) {
    let text = Document::parse(markup).plain_text();
    match text.len() > EXCERPT {
        false => (json!(text), false),
        true => {
            let start = &text[..text.floor_char_boundary(EXCERPT)];
            let more = "get_tasks with the format html gives all of it, and its version";
            (json!(format!("{start}… (cut here; {more})")), true)
        }
    }
}

/// The folders that are different, by id. Only names and places are compared.
fn folders(both: &Both<'_>, within: Option<FolderId>) -> BTreeMap<FolderId, Value> {
    let below = |sight: &Sight| -> BTreeSet<FolderId> {
        match within {
            Some(folder) => sight.catalog.folders_under(folder).into_iter().collect(),
            None => sight.catalog.folders.keys().copied().collect(),
        }
    };
    let (then, now) = (both.then, both.now);
    let mut found = BTreeMap::new();
    for id in below(then).into_iter().chain(below(now)) {
        let (was, is) = (then.sees_folder(id), now.sees_folder(id));
        let row = match (then.catalog.folders.get(&id), now.catalog.folders.get(&id)) {
            (Some(before), Some(after)) if was && is => {
                if before.title == after.title && !both.is_moved(id) {
                    continue;
                }
                json!({ "is": "changed", "was": then.path(id), "now": now.path(id) })
            }
            // Below, this becomes "deleted" for what is in the recycle bin.
            (Some(_), None) if was => json!({ "is": "gone", "was": then.path(id) }),
            (None, Some(_)) if is => json!({ "is": "added", "now": now.path(id) }),
            _ => continue,
        };
        found.insert(id, row);
    }
    found
}

async fn with_bin(sight: &Sight, mut folders: BTreeMap<FolderId, Value>) -> Said<Value> {
    let gone = folders.iter().filter(|(_, row)| row["is"] == "gone").map(|(id, _)| *id).collect();
    let in_bin = sight.backend().in_bin(Vec::new(), gone).await;
    let in_bin = in_bin.map_err(|error| sorry(&error))?;
    for id in in_bin.folders.into_keys() {
        if let Some(row) = folders.get_mut(&id) {
            row["is"] = json!("deleted");
        }
    }
    let rows = folders.into_iter().map(|(id, mut row)| {
        row["id"] = json!(id.0);
        row
    });
    let (mut rows, left) = fit(rows.collect());
    if left > 0 {
        rows.push(json!(format!("and {left} more")));
    }
    Ok(json!(rows))
}
