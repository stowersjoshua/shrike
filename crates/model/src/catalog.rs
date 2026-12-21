//! Reference data that every view needs: folders, people, workflows and field definitions.

use std::collections::HashMap;

use jiff::civil::Date;
use serde::{Deserialize, Serialize};

use crate::{ContactId, FieldId, FolderId, ItemTypeId, StatusId, WorkflowId};

/// An immutable snapshot of the reference data. Replaced as a whole when any of it changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    /// Spaces, in display order. These are the roots of the folder graph.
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
    Cancelled,
}

/// 0xRRGGBB, as Wrike defines it. Views adapt it to the light or dark style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Color(pub u32);

impl Color {
    /// For statuses and options whose colour is unknown.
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
    /// Extra days off, sorted.
    pub holidays: Vec<Date>,
}

impl Default for WorkCalendar {
    fn default() -> Self {
        Self { workdays: [true, true, true, true, true, false, false], holidays: Vec::new() }
    }
}
