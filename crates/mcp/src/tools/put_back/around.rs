//! Puts tasks back where they were, and the links between them. Each edit alone can be impossible
//! by now, and one of those would make the backend refuse all of them.

use std::collections::{HashMap, HashSet};

use model::{BackendError, Edit, FolderId, Link, LinkId, TaskId, replay};

use super::{Pair, note};
use crate::tools::Said;
use crate::tools::both::{Both, Part};
use crate::tools::draft::Draft;
use crate::tools::sight::{Sight, sorry};

/// The end of a link that is not this task.
fn other(link: &Link, id: TaskId) -> TaskId {
    if link.predecessor == id { link.successor } else { link.predecessor }
}

/// The tasks above them and at the other end of their links.
pub(super) struct Others {
    there: HashSet<TaskId>,
    reached: HashSet<TaskId>,
}

impl Others {
    pub async fn of(draft: &mut Draft<'_>, both: &Both<'_>, pairs: &[Pair]) -> Said<Self> {
        let mut all = HashSet::new();
        for Pair { then, now, .. } in pairs {
            all.extend(then.task.parents.iter().copied());
            all.extend(now.parents.iter().map(|task| task.id));
            for (link, _) in then.links.iter().chain(&now.links) {
                all.extend([link.predecessor, link.successor]);
            }
        }
        let all: Vec<TaskId> = all.into_iter().collect();
        // One that is only known still, below something that was deleted, is no place.
        let there: Vec<TaskId> = both.placed(&all).await?.into_keys().collect();
        draft.load(&there).await?;
        let reached = draft.sight.within_reach(&there).await?;
        Ok(Self { there: there.into_iter().collect(), reached })
    }

    /// Why nothing can be done with the other task.
    fn why_not(&self, id: TaskId) -> Option<String> {
        match self.there.contains(&id) {
            false => Some(format!("task {} is not there. Put it back first", id.0)),
            true if !self.reached.contains(&id) => {
                Some(format!("the user does not let you change task {}", id.0))
            }
            true => None,
        }
    }
}

/// Puts tasks into the folders and below the tasks where they were, and takes them out of the
/// others. Each has a place at any time, and none is ever below itself, so this goes round as long
/// as one step makes the next one possible.
pub(super) async fn put_back_places(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    pairs: &[Pair],
    others: &Others,
) -> Said<()> {
    let mut open: Vec<(TaskId, Edit)> = Vec::new();
    let reached = both.now.reached_folders();
    let may_change = |id: &FolderId| reached.as_ref().is_none_or(|reached| reached.contains(id));
    let not_allowed = |id: FolderId| format!("the user does not let you change folder {}", id.0);
    for pair in pairs {
        let (id, then, now) = (pair.id(), &pair.then, &pair.now);
        if pair.has(Part::Folders) {
            for folder in both.lost_folders(&then.task, &now.task) {
                if !both.now.sees_folder(folder) {
                    let path = both.then.path(folder);
                    let what = format!(
                        "the folder {} “{path}” is not there. If it was deleted, put it back \
                         first, with folders",
                        folder.0
                    );
                    note(draft, &now.task, &what);
                } else if may_change(&folder) {
                    open.push((id, Edit::AddFolder(id, folder)));
                } else {
                    note(draft, &now.task, &not_allowed(folder));
                }
            }
            for folder in both.new_folders(&then.task, &now.task) {
                if may_change(&folder) {
                    open.push((id, Edit::RemoveFolder(id, folder)));
                } else {
                    note(draft, &now.task, &not_allowed(folder));
                }
            }
        }
        if pair.has(Part::Parents) {
            let lost = both.lost_parents(then, now, &pair.looked).into_iter();
            let lost = lost.map(|parent| (parent, Edit::AddParent(id, parent)));
            let new = both.new_parents(then, now).into_iter();
            let new = new.map(|parent| (parent, Edit::RemoveParent(id, parent)));
            for (parent, edit) in lost.chain(new) {
                match others.why_not(parent) {
                    None => open.push((id, edit)),
                    Some(why) => {
                        let what = format!("it is not below the same tasks as then: {why}");
                        note(draft, &now.task, &what);
                    }
                }
            }
        }
    }
    // First what adds a place.
    open.sort_by_key(|(_, edit)| matches!(edit, Edit::RemoveFolder(..) | Edit::RemoveParent(..)));
    let mut family = Family::default();
    loop {
        let mut left = Vec::new();
        let before = open.len();
        for (id, edit) in open {
            let is_possible = match edit {
                Edit::AddParent(id, parent) => !family.is_below(draft, parent, id).await?,
                Edit::RemoveFolder(id, folder) => {
                    has_place(draft, both, others, id, |place| place != Place::Folder(folder))?
                }
                Edit::RemoveParent(id, parent) => {
                    has_place(draft, both, others, id, |place| place != Place::Below(parent))?
                }
                _ => true,
            };
            if !is_possible {
                left.push((id, edit));
                continue;
            }
            draft.push(edit)?;
        }
        if left.is_empty() || left.len() == before {
            open = left;
            break;
        }
        open = left;
    }
    for (id, edit) in open {
        let what = match edit {
            // The way from one to the other can go through tasks that are hidden.
            Edit::AddParent(_, parent) if both.now.is_limited() => {
                format!("it cannot be below task {} again now", parent.0)
            }
            Edit::AddParent(_, parent) => format!(
                "it cannot be below task {} again, because that is below this one now",
                parent.0
            ),
            _ => "it stays where it is, because it has to be somewhere".to_owned(),
        };
        let task = draft.task(id)?.clone();
        note(draft, &task, &what);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Folder(FolderId),
    Below(TaskId),
}

/// Whether a task has such a place with the edits so far. One that was deleted is none.
fn has_place(
    draft: &Draft<'_>,
    both: &Both<'_>,
    others: &Others,
    id: TaskId,
    is_such: impl Fn(Place) -> bool,
) -> Said<bool> {
    let task = draft.task(id)?;
    let folders = task.folders.iter().filter(|id| both.now.catalog.folders.contains_key(id));
    let parents = task.parents.iter().filter(|id| others.there.contains(id));
    let mut places =
        folders.map(|id| Place::Folder(*id)).chain(parents.map(|id| Place::Below(*id)));
    Ok(places.any(is_such))
}

/// Which tasks are above which.
#[derive(Default)]
struct Family(HashMap<TaskId, Vec<TaskId>>);

impl Family {
    /// Whether a task is somewhere below another one with the edits so far, or is the same. Looks
    /// at everything, also at what the agent does not see.
    async fn is_below(&mut self, draft: &Draft<'_>, id: TaskId, above: TaskId) -> Said<bool> {
        let mut seen = HashSet::from([id]);
        let mut open = vec![id];
        while let Some(at) = open.pop() {
            if at == above {
                return Ok(true);
            }
            let mut parents = match self.0.get(&at) {
                Some(parents) => parents.clone(),
                None => {
                    let parents: Vec<TaskId> = match draft.sight.backend().detail(at).await {
                        Ok(detail) => detail.parents.iter().map(|task| task.id).collect(),
                        Err(BackendError::NotFound) => Vec::new(),
                        Err(error) => return Err(sorry(&error)),
                    };
                    self.0.insert(at, parents.clone());
                    parents
                }
            };
            for edit in &draft.edits {
                match edit {
                    Edit::AddParent(task, parent) if *task == at => parents.push(*parent),
                    Edit::RemoveParent(task, parent) if *task == at => {
                        parents.retain(|id| id != parent);
                    }
                    _ => {}
                }
            }
            open.extend(parents.into_iter().filter(|id| seen.insert(*id)));
        }
        Ok(false)
    }
}

/// Removes the links that were not there then.
pub(super) fn remove_links(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    pairs: &[Pair],
    others: &Others,
) -> Said<Web> {
    let mut web = Web::default();
    for pair in pairs.iter().filter(|pair| pair.has(Part::Links)) {
        for link in both.links(&pair.then, &pair.now, &pair.looked).new {
            if web.gone.contains(&link.id) {
                continue;
            }
            if let Some(why) = others.why_not(other(&link, pair.id())) {
                note(draft, &pair.now.task, &format!("a new link stays, because {why}"));
                continue;
            }
            web.gone.insert(link.id);
            draft.push(Edit::RemoveLink(link.id))?;
        }
    }
    Ok(web)
}

/// The links with the edits so far.
#[derive(Default)]
pub(super) struct Web {
    gone: HashSet<LinkId>,
    new: Vec<Link>,
    /// Those of each task before the edits.
    known: HashMap<TaskId, Vec<Link>>,
}

impl Web {
    /// All links on the ways that lead on from a task, also those that the agent does not see.
    async fn after(&mut self, sight: &Sight, from: TaskId) -> Said<Vec<Link>> {
        let mut seen = HashSet::from([from]);
        let mut open = vec![from];
        let mut all = Vec::new();
        while let Some(at) = open.pop() {
            let known = match self.known.get(&at) {
                Some(links) => links.clone(),
                None => {
                    let links: Vec<Link> = match sight.backend().detail(at).await {
                        Ok(detail) => detail.links.into_iter().map(|(link, _)| link).collect(),
                        Err(BackendError::NotFound) => Vec::new(),
                        Err(error) => return Err(sorry(&error)),
                    };
                    self.known.insert(at, links.clone());
                    links
                }
            };
            let links = known.iter().filter(|link| !self.gone.contains(&link.id)).chain(&self.new);
            for link in links.filter(|link| link.predecessor == at) {
                all.push(*link);
                if seen.insert(link.successor) {
                    open.push(link.successor);
                }
            }
        }
        Ok(all)
    }
}

pub(super) async fn put_back_links(
    draft: &mut Draft<'_>,
    both: &Both<'_>,
    pairs: &[Pair],
    others: &Others,
    mut web: Web,
) -> Said<()> {
    let mut done = HashSet::new();
    for pair in pairs.iter().filter(|pair| pair.has(Part::Links)) {
        let links = both.links(&pair.then, &pair.now, &pair.looked);
        let changed = links.changed.into_iter().map(|(before, now)| (before, Some(now)));
        for (before, now) in changed.chain(links.lost.into_iter().map(|link| (link, None))) {
            let (predecessor, successor) = (before.predecessor, before.successor);
            if !done.insert((predecessor, successor)) {
                continue;
            }
            let other = other(&before, pair.id());
            let mut why = others.why_not(other);
            if why.is_none() {
                let mut links = web.after(both.now, successor).await?;
                // One that only changes is not in its own way.
                links.retain(|link| (link.predecessor, link.successor) != (predecessor, successor));
                let (first, second) = (draft.task(predecessor)?, draft.task(successor)?);
                let possible = replay::check_link(&links, first, second, before.kind);
                why = possible.err().map(|error| match both.now.is_limited() {
                    // The circle can go through tasks that are hidden.
                    true => "it is not possible now".to_owned(),
                    false => sorry(&error).trim_end_matches('.').to_owned(),
                });
            }
            if let Some(why) = why {
                let what =
                    format!("its link with task {} is not as it was, because {why}", other.0);
                note(draft, &pair.now.task, &what);
                continue;
            }
            let (kind, lag) = (before.kind, before.lag);
            match now {
                Some(now) => draft.push(Edit::ChangeLink { link: now.id, kind, lag })?,
                None => {
                    web.new.push(before);
                    draft.push(Edit::AddLink { predecessor, successor, kind, lag })?;
                }
            }
        }
    }
    Ok(())
}
