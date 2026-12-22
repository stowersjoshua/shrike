//! Reference data that every view needs: folders, people, workflows and field definitions.

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{ContactId, FieldId, FolderId, ItemTypeId, StatusId, WorkflowId};

/// An immutable snapshot of the reference data. Replaced as a whole when any of it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    /// Spaces, in display order. They are roots of the folder graph, like the folders
    /// [`outside`](Self::outside) of them.
    pub spaces: Vec<FolderId>,
    pub folders: HashMap<FolderId, Folder>,
    pub contacts: HashMap<ContactId, Contact>,
    pub statuses: HashMap<StatusId, Status>,
    pub workflows: HashMap<WorkflowId, Workflow>,
    pub fields: HashMap<FieldId, Field>,
    pub item_types: HashMap<ItemTypeId, ItemType>,
    pub calendar: WorkCalendar,
    /// The signed-in user.
    pub me: Option<ContactId>,
    /// Spaces that are kept in sync and available offline.
    pub synced: Vec<FolderId>,
}

impl Catalog {
    /// Active for an unknown status, so that a task is never hidden because the reference data
    /// is behind.
    pub fn status_group(&self, status: StatusId) -> StatusGroup {
        self.statuses.get(&status).map_or(StatusGroup::Active, |s| s.group)
    }

    /// The folder's own workflow, or the one of its nearest ancestor.
    pub fn workflow_of(&self, folder: FolderId) -> Option<WorkflowId> {
        self.walk(folder, |f| &f.parents)
            .into_iter()
            .find_map(|id| self.folders.get(&id).and_then(|f| f.workflow))
    }

    /// What a new task in this folder starts with, as far as we can tell: the first active status
    /// on offer. The server may decide otherwise.
    pub fn default_status(&self, workflow: Option<WorkflowId>) -> Option<StatusId> {
        let workflow = match workflow {
            Some(id) => self.workflows.get(&id),
            None => self.workflows.values().min_by_key(|w| w.id),
        }?;
        workflow
            .statuses
            .iter()
            .filter_map(|id| self.statuses.get(id))
            .find(|s| s.group == StatusGroup::Active && !s.hidden)
            .map(|s| s.id)
    }

    /// The folder itself and everything below it, each once, nearest first.
    pub fn folders_under(&self, folder: FolderId) -> Vec<FolderId> {
        self.walk(folder, |f| &f.children)
    }

    /// The topmost folders that are in no space, by title. Old accounts have them, and folders are
    /// shared without the space they are in.
    pub fn outside(&self) -> Vec<FolderId> {
        let is_known = |id: &FolderId| self.folders.contains_key(id);
        let mut found: Vec<&Folder> = self
            .folders
            .values()
            .filter(|folder| !folder.parents.iter().any(is_known))
            .filter(|folder| !self.spaces.contains(&folder.id))
            .collect();
        found.sort_by_cached_key(|folder| (folder.title.to_lowercase(), folder.id));
        found.into_iter().map(|folder| folder.id).collect()
    }

    /// Where a folder is, such as "Field Robotics / Harbor Drone". Uses the first parent.
    pub fn location(&self, folder: FolderId) -> String {
        let mut path = Vec::new();
        let mut next = Some(folder);
        while let Some(id) = next
            && !path.contains(&id)
        {
            path.push(id);
            next = self.folders.get(&id).and_then(|f| f.parents.first().copied());
        }
        let titles: Vec<&str> = path
            .iter()
            .rev()
            .filter_map(|id| self.folders.get(id))
            .map(|f| f.title.as_str())
            .collect();
        titles.join(" / ")
    }

    /// Adds a new folder, or one that comes back. It goes behind the other children of its parents.
    pub fn put_folder(&mut self, folder: Folder) {
        for parent in &folder.parents {
            if let Some(parent) = self.folders.get_mut(parent)
                && !parent.children.contains(&folder.id)
            {
                parent.children.push(folder.id);
            }
        }
        self.folders.insert(folder.id, folder);
    }

    /// Returns whether that is a new name.
    pub fn rename_folder(&mut self, id: FolderId, title: &str) -> bool {
        let Some(folder) = self.folders.get_mut(&id) else { return false };
        let is_new = folder.title != title.trim();
        title.trim().clone_into(&mut folder.title);
        is_new
    }

    /// Takes out a folder in which nothing is, and returns it for
    /// [`put_folder`](Self::put_folder).
    pub fn remove_folder(&mut self, id: FolderId) -> Option<Folder> {
        let folder = self.folders.remove(&id)?;
        for other in self.folders.values_mut() {
            other.children.retain(|child| *child != id);
        }
        Some(folder)
    }

    /// Breadth first, safe against cycles.
    fn walk(&self, from: FolderId, next: impl Fn(&Folder) -> &Vec<FolderId>) -> Vec<FolderId> {
        let mut seen = HashSet::from([from]);
        let mut found = vec![from];
        let mut at = 0;
        while let Some(id) = found.get(at) {
            at += 1;
            if let Some(folder) = self.folders.get(id) {
                found.extend(next(folder).iter().copied().filter(|id| seen.insert(*id)));
            }
        }
        found
    }
}

/// A space, folder or project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: FolderId,
    pub title: String,
    pub kind: FolderKind,
    /// A folder can be in several places, so this is a graph. Guard walks against cycles.
    pub parents: Vec<FolderId>,
    pub children: Vec<FolderId>,
    pub workflow: Option<WorkflowId>,
    /// Custom fields shown as columns for this folder.
    pub columns: Vec<FieldId>,
    pub permalink: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FolderKind {
    Space,
    Folder,
    Project {
        status: Option<StatusId>,
        start: Option<Date>,
        end: Option<Date>,
        owners: Vec<ContactId>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Contact {
    pub id: ContactId,
    pub name: String,
    /// One or two capital letters for the avatar.
    pub initials: String,
    /// What Wrike's markup uses in place of `id`: the `rel` of a mention. Never shown.
    pub mention_key: String,
    pub is_group: bool,
    /// Deleted people still appear on old items but cannot be assigned.
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    pub id: WorkflowId,
    pub name: String,
    /// In display order, hidden ones included.
    pub statuses: Vec<StatusId>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub id: StatusId,
    pub workflow: WorkflowId,
    pub name: String,
    pub group: StatusGroup,
    pub color: Color,
    /// Still valid on existing tasks, but not offered for new choices.
    pub hidden: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum StatusGroup {
    Active,
    Completed,
    Deferred,
    Canceled,
}

impl StatusGroup {
    /// Whether there is still something to do. Deferred work is open, it only has to wait.
    pub fn is_open(self) -> bool {
        matches!(self, Self::Active | Self::Deferred)
    }
}

/// 0xRRGGBB, as Wrike defines it. Views adapt it to the light or dark style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Color(pub u32);

impl Color {
    /// For statuses and options whose color is unknown.
    pub const NEUTRAL: Self = Self(0x9a9996);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub id: FieldId,
    pub title: String,
    pub kind: FieldKind,
    /// The server refuses edits, or the format is not understood well enough to write it.
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FieldKind {
    Text,
    Number {
        decimals: u8,
        thousands: bool,
    },
    Percentage {
        decimals: u8,
    },
    /// ISO currency code.
    Currency {
        code: String,
        decimals: u8,
    },
    Date,
    Duration,
    Checkbox,
    Dropdown {
        options: Vec<FieldOption>,
        allow_other: bool,
    },
    MultiSelect {
        options: Vec<FieldOption>,
    },
    Contacts,
    /// Calculated, linked or unknown. Always read-only.
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FieldOption {
    pub value: String,
    pub color: Option<Color>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemType {
    pub id: ItemTypeId,
    pub title: String,
    pub for_projects: bool,
}

/// Which days count as working days.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkCalendar {
    /// Monday first.
    pub workdays: [bool; 7],
    /// Extra days off. Must be sorted.
    pub holidays: Vec<Date>,
}

impl Default for WorkCalendar {
    fn default() -> Self {
        Self { workdays: [true, true, true, true, true, false, false], holidays: Vec::new() }
    }
}
