//! What is different between a snapshot and the current data. What cannot be known is never taken
//! for a difference.

use std::collections::{BTreeSet, HashMap, HashSet};

use model::{
    Field, FieldId, FieldKind, FieldValue, FolderId, Link, Schedule, SyncState, Task, TaskDetail,
    TaskId,
};

use super::Said;
use super::places::{Place, Places};
use super::sight::Sight;
use super::text::is_same;
use crate::access::Kind;

/// A part of a task that can be compared and put back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Title,
    Status,
    Dates,
    Importance,
    Assignees,
    Fields,
    Folders,
    Parents,
    Description,
    Links,
}

pub(super) const PARTS: [(&str, Part); 10] = [
    ("title", Part::Title),
    ("status", Part::Status),
    ("dates", Part::Dates),
    ("importance", Part::Importance),
    ("assignees", Part::Assignees),
    ("fields", Part::Fields),
    ("folders", Part::Folders),
    ("parents", Part::Parents),
    ("description", Part::Description),
    ("links", Part::Links),
];

impl Part {
    /// What the agent has to be allowed to change for it.
    pub fn kind(self) -> Kind {
        match self {
            Self::Title | Self::Description => Kind::Text,
            Self::Status => Kind::Status,
            Self::Dates => Kind::Dates,
            Self::Importance | Self::Fields => Kind::Fields,
            Self::Assignees => Kind::People,
            Self::Folders | Self::Parents => Kind::Places,
            Self::Links => Kind::Links,
        }
    }
}

/// What has to be looked up to compare a task.
#[derive(Debug, Default)]
pub(super) struct Looked {
    /// Whether its description is not known on one of the sides.
    pub is_unread: bool,
    /// Tasks that it was below and that were deleted. Its row may still name them.
    deleted: HashSet<TaskId>,
    /// Tasks at the other end of links that are missing on one side only because the space of the
    /// other task was not kept on this computer. Wrike has the link all the time.
    unknown: HashSet<TaskId>,
}

/// The two states that are compared. Both show only what the agent may see now.
pub(super) struct Both<'a> {
    pub then: &'a Sight,
    pub now: &'a Sight,
    pub places: Places,
}

/// Links between the same two tasks are the same link, also if somebody has made it anew.
#[derive(Debug, Default)]
pub(super) struct Links {
    /// Only in the snapshot.
    pub lost: Vec<Link>,
    /// Then and now.
    pub changed: Vec<(Link, Link)>,
    /// Only in the current data.
    pub new: Vec<Link>,
}

impl Links {
    pub fn is_empty(&self) -> bool {
        self.lost.is_empty() && self.changed.is_empty() && self.new.is_empty()
    }
}

impl<'a> Both<'a> {
    pub fn new(then: &'a Sight, now: &'a Sight) -> Self {
        let places = Places::new(then.backend(), now.backend(), &now.catalog);
        Self { then, now, places }
    }
}

impl Both<'_> {
    /// Whether two rows can only differ in what is compared elsewhere. An edit that waits does not
    /// change the time, so such a row says little.
    pub fn is_same_row(then: &Task, now: &Task) -> bool {
        then == now && now.sync == SyncState::Synced
    }

    /// Whether a task that the agent does not see in the snapshot was not there. It could have been
    /// in a folder that the agent does not see.
    fn was_not_there(&self, task: &Task) -> bool {
        !self.now.is_limited() || self.then.taken().is_some_and(|taken| task.created > taken)
    }

    pub fn lost_folders(&self, then: &Task, now: &Task) -> Vec<FolderId> {
        // A folder that was deleted can still be named.
        let is_in =
            |id: &FolderId| now.folders.contains(id) && self.now.catalog.folders.contains_key(id);
        let lost = then.folders.iter().filter(|id| !is_in(id));
        lost.copied().filter(|id| self.then.sees_folder(*id)).collect()
    }

    pub fn new_folders(&self, then: &Task, now: &Task) -> Vec<FolderId> {
        let new = now.folders.iter().filter(|id| !then.folders.contains(id));
        let was_seen = |id: &FolderId| {
            self.then.sees_folder(*id) || !self.then.catalog.folders.contains_key(id)
        };
        new.copied().filter(|id| self.now.sees_folder(*id) && was_seen(id)).collect()
    }

    pub fn lost_parents(
        &self,
        then: &TaskDetail,
        now: &TaskDetail,
        looked: &Looked,
    ) -> Vec<TaskId> {
        let is_below = |id: &TaskId| now.task.parents.contains(id) && !looked.deleted.contains(id);
        let lost = then.task.parents.iter().filter(|id| !is_below(id));
        lost.copied().filter(|id| self.then.sees_task(*id)).collect()
    }

    pub fn new_parents(&self, then: &TaskDetail, now: &TaskDetail) -> Vec<TaskId> {
        let new = now.parents.iter().filter(|task| !then.task.parents.contains(&task.id));
        let new = new.filter(|task| self.then.sees_task(task.id) || self.was_not_there(task));
        new.map(|task| task.id).collect()
    }

    pub fn links(&self, then: &TaskDetail, now: &TaskDetail, looked: &Looked) -> Links {
        let ends = |link: &Link| (link.predecessor, link.successor);
        let mut links = Links::default();
        for (before, other) in &then.links {
            match now.links.iter().find(|(link, _)| ends(link) == ends(before)) {
                None if looked.unknown.contains(&other.id) => {}
                None => links.lost.push(*before),
                Some((link, _)) if (link.kind, link.lag) != (before.kind, before.lag) => {
                    links.changed.push((*before, *link));
                }
                Some(_) => {}
            }
        }
        for (link, other) in &now.links {
            let is_new = !then.links.iter().any(|(before, _)| ends(before) == ends(link));
            if is_new
                && !looked.unknown.contains(&other.id)
                && (self.then.sees_task(other.id) || self.was_not_there(other))
            {
                links.new.push(*link);
            }
        }
        links
    }

    /// Those with another value. Calculated ones follow from the others.
    pub fn fields(&self, then: &Task, now: &Task) -> Vec<FieldId> {
        let mut ids: Vec<FieldId> = then.fields.keys().chain(now.fields.keys()).copied().collect();
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| {
            let field = self.now.field(*id).or_else(|| self.then.field(*id));
            field.is_some_and(can_change) && !same_value(then.fields.get(id), now.fields.get(id))
        });
        ids
    }

    /// The parts that are different, and whether the description is unknown on one of the sides.
    pub fn differences(
        &self,
        then: &TaskDetail,
        now: &TaskDetail,
        looked: &Looked,
    ) -> (Vec<Part>, bool) {
        let (before, after) = (&then.task, &now.task);
        let is_unread = looked.is_unread;
        let is_other = |part: Part| match part {
            Part::Title => before.title != after.title,
            Part::Status => before.status != after.status,
            Part::Dates => !same_dates(&before.schedule, &after.schedule),
            Part::Importance => before.importance != after.importance,
            Part::Assignees => !same_set(&before.assignees, &after.assignees),
            Part::Fields => !self.fields(before, after).is_empty(),
            Part::Folders => {
                !self.lost_folders(before, after).is_empty()
                    || !self.new_folders(before, after).is_empty()
            }
            Part::Parents => {
                !self.lost_parents(then, now, looked).is_empty()
                    || !self.new_parents(then, now).is_empty()
            }
            Part::Description => !is_unread && !is_same(&then.description, &now.description),
            Part::Links => !self.links(then, now, looked).is_empty(),
        };
        let parts = PARTS.into_iter().map(|(_, part)| part).filter(|part| is_other(*part));
        (parts.collect(), is_unread && self.now.access().descriptions)
    }

    /// For [`differences`](Self::differences) of this task.
    pub async fn look(&self, then: &TaskDetail, now: &TaskDetail) -> Said<Looked> {
        let id = now.task.id;
        let is_unread =
            !self.then.unread(&[id]).await?.is_empty() || !self.now.unread(&[id]).await?.is_empty();
        let mut looked = Looked { is_unread, ..Looked::default() };
        for (id, place) in self.places.of(&then.task.parents).await? {
            if matches!(place, Place::Deleted(_)) {
                looked.deleted.insert(id);
            }
        }
        let other =
            |link: &Link| if link.predecessor == id { link.successor } else { link.predecessor };
        let ends = |detail: &TaskDetail| -> HashSet<TaskId> {
            detail.links.iter().map(|(link, _)| other(link)).collect()
        };
        let (before, after) = (ends(then), ends(now));
        let lost: Vec<TaskId> = before.difference(&after).copied().collect();
        let left_out = self.places.of(&lost).await?.into_iter();
        looked.unknown.extend(left_out.filter(|(_, p)| *p == Place::LeftOut).map(|(id, _)| id));
        for (link, task) in &now.links {
            let id = other(link);
            let is_older = self.then.taken().is_none_or(|taken| task.created <= taken);
            if is_older && !before.contains(&id) && !self.places.was_there(id).await? {
                looked.unknown.insert(id);
            }
        }
        Ok(looked)
    }

    /// Those of the tasks of the snapshot that are there now. One whose parent was deleted may
    /// still be known, but it is nowhere.
    pub async fn present(&self, then: &HashMap<TaskId, Task>) -> Said<HashMap<TaskId, Task>> {
        let ids: Vec<TaskId> = then.keys().copied().collect();
        self.placed(&ids).await
    }

    /// The same by their ids.
    pub async fn placed(&self, ids: &[TaskId]) -> Said<HashMap<TaskId, Task>> {
        let mut found = self.now.some(ids).await?;
        let is_in = |id: &FolderId| self.now.catalog.folders.contains_key(id);
        let doubtful = found.values().filter(|task| !task.folders.iter().any(is_in));
        let doubtful: Vec<TaskId> = doubtful.map(|task| task.id).collect();
        for (id, place) in self.places.of(&doubtful).await? {
            if place != Place::Here {
                found.remove(&id);
            }
        }
        Ok(found)
    }

    /// Whether a folder of both sides is in another place, as far as the agent sees.
    pub fn is_moved(&self, id: FolderId) -> bool {
        let seen = |sight: &Sight| -> BTreeSet<FolderId> {
            let folder = sight.catalog.folders.get(&id);
            let parents = folder.into_iter().flat_map(|folder| &folder.parents).copied();
            parents.filter(|id| sight.sees_folder(*id)).collect()
        };
        seen(self.then) != seen(self.now)
    }

    /// Whether there are spaces that are not kept on this computer. A task that has moved into one
    /// looks as if it was deleted for good.
    pub fn may_have_left(&self) -> bool {
        let mut spaces = self.now.catalog.spaces.iter();
        spaces.any(|id| self.now.is_left_out(*id))
    }
}

/// Whether anybody can give the field a value here.
pub(super) fn can_change(field: &Field) -> bool {
    !field.read_only && field.kind != FieldKind::Other
}

fn same_set<T: PartialEq>(one: &[T], other: &[T]) -> bool {
    one.len() == other.len() && one.iter().all(|item| other.contains(item))
}

/// Wrike gives back other times of the day than were sent, and nobody sees them.
pub(super) fn same_dates(one: &Schedule, other: &Schedule) -> bool {
    let shown = |schedule: &Schedule| {
        let on_weekends = matches!(schedule, Schedule::Planned { work_on_weekends: true, .. });
        let duration = schedule.duration().filter(|minutes| *minutes > 0);
        (schedule.start(), schedule.due(), duration, schedule.is_milestone(), on_weekends)
    };
    shown(one) == shown(other)
}

fn same_value(one: Option<&FieldValue>, other: Option<&FieldValue>) -> bool {
    match (one, other) {
        (Some(FieldValue::Number(one)), Some(FieldValue::Number(other))) => {
            let read = |text: &str| text.trim().parse::<f64>().ok();
            one == other || read(one).is_some_and(|number| read(other) == Some(number))
        }
        (Some(FieldValue::Contacts(one)), Some(FieldValue::Contacts(other))) => {
            same_set(one, other)
        }
        (Some(FieldValue::Choices(one)), Some(FieldValue::Choices(other))) => same_set(one, other),
        _ => one == other,
    }
}
