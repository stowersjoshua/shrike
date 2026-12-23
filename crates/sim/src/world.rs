use std::collections::HashMap;

use api::request::{FolderField, FolderListField, TaskField, TaskListField};
use api::wire::{self, ItemScope, StatusGroup};
use api::{ErrorCode, Id, NetError};
use jiff::Timestamp;
use jiff::civil::Date;
use serde_json::Value;

use crate::Quirks;
use crate::calendar::{Calendar, week_of};
use crate::log::Entity;
use crate::quirks::Gone;
use crate::table::{Row, Table};
use crate::text;

/// Every id starts like this; two letters for the kind and a number follow.
const PREFIX: &str = "IEASIMUL";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Contact,
    /// Also spaces and projects.
    Folder,
    Task,
    Dependency,
    Comment,
    Attachment,
    Timelog,
    TimelogCategory,
    Workflow,
    Status,
    CustomField,
    ItemType,
    Approval,
    Schedule,
    Exclusion,
}

impl Kind {
    const ALL: [Self; 15] = [
        Self::Contact,
        Self::Folder,
        Self::Task,
        Self::Dependency,
        Self::Comment,
        Self::Attachment,
        Self::Timelog,
        Self::TimelogCategory,
        Self::Workflow,
        Self::Status,
        Self::CustomField,
        Self::ItemType,
        Self::Approval,
        Self::Schedule,
        Self::Exclusion,
    ];

    fn code(self) -> &'static str {
        match self {
            Self::Contact => "KU",
            Self::Folder => "I4",
            Self::Task => "KQ",
            Self::Dependency => "IU",
            Self::Comment => "IM",
            Self::Attachment => "IY",
            Self::Timelog => "JI",
            Self::TimelogCategory => "JE",
            Self::Workflow => "K4",
            Self::Status => "JM",
            Self::CustomField => "JU",
            Self::ItemType => "PI",
            Self::Approval => "MQ",
            Self::Schedule => "ML",
            Self::Exclusion => "MN",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Contact => "Contact",
            Self::Folder => "Folder",
            Self::Task => "Task",
            Self::Dependency => "Dependency",
            Self::Comment => "Comment",
            Self::Attachment => "Attachment",
            Self::Timelog => "Timelog",
            Self::TimelogCategory => "Timelog category",
            Self::Workflow => "Workflow",
            Self::Status => "Custom status",
            Self::CustomField => "Custom field",
            Self::ItemType => "Custom item type",
            Self::Approval => "Approval",
            Self::Schedule => "Work schedule",
            Self::Exclusion => "Exclusion",
        }
    }

    /// `None` if this cannot be an id at all.
    fn of(id: &Id) -> Option<Self> {
        let rest = id.as_str().strip_prefix(PREFIX)?;
        let (code, number) = rest.split_at_checked(2)?;
        let is_number = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
        Self::ALL.into_iter().find(|kind| is_number && kind.code() == code)
    }
}

/// What the token's user may do with a folder and everything in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// It is missing from lists, and asking for it by id is refused.
    None,
    Read,
    Full,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TaskRow {
    pub id: Id,
    pub number: u32,
    pub title: String,
    pub description: String,
    pub status: Id,
    pub group: StatusGroup,
    pub importance: wire::Importance,
    pub created: Timestamp,
    pub updated: Timestamp,
    pub completed: Option<Timestamp>,
    pub dates: wire::TaskDates,
    /// Higher comes first.
    pub rank: u64,
    pub parents: Vec<Id>,
    pub supers: Vec<Id>,
    pub subs: Vec<Id>,
    pub dependencies: Vec<Id>,
    pub shared: Vec<Id>,
    pub authors: Vec<Id>,
    pub responsibles: Vec<Id>,
    pub followers: Vec<Id>,
    pub metadata: Vec<wire::Metadata>,
    pub custom_fields: Vec<wire::CustomFieldValue>,
    pub item_type: Option<Id>,
    pub schedule: Option<Id>,
    pub recurrent: bool,
    pub attachments: u32,
    pub bin: Option<Binned>,
}

/// What a deleted task was connected to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Binned {
    pub parents: Vec<Id>,
    pub supers: Vec<Id>,
    pub dependencies: Vec<wire::Dependency>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FolderRow {
    pub id: Id,
    pub number: u32,
    pub title: String,
    pub description: String,
    pub color: Option<String>,
    pub created: Timestamp,
    pub updated: Timestamp,
    pub parents: Vec<Id>,
    pub children: Vec<Id>,
    pub shared: Vec<Id>,
    pub scope: ItemScope,
    /// The parents before it was deleted.
    pub old_parents: Vec<Id>,
    pub workflow: Option<Id>,
    pub metadata: Vec<wire::Metadata>,
    pub custom_fields: Vec<wire::CustomFieldValue>,
    pub columns: Vec<Id>,
    pub item_type: Option<Id>,
    pub project: Option<wire::Project>,
    pub is_space: bool,
    pub attachments: u32,
    /// `None` means as in the parents.
    pub access: Option<Access>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AttachmentRow {
    pub wire: wire::Attachment,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WorkflowRow {
    pub space: Option<Id>,
    pub wire: wire::Workflow,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExclusionRow {
    pub schedule: Id,
    pub wire: wire::ScheduleExclusion,
}

impl Row for TaskRow {
    fn id(&self) -> &Id {
        &self.id
    }
}
impl Row for FolderRow {
    fn id(&self) -> &Id {
        &self.id
    }
}
impl Row for AttachmentRow {
    fn id(&self) -> &Id {
        &self.wire.id
    }
}
impl Row for WorkflowRow {
    fn id(&self) -> &Id {
        &self.wire.id
    }
}
impl Row for ExclusionRow {
    fn id(&self) -> &Id {
        &self.wire.id
    }
}

/// Everything the fake Wrike knows. Make one with [`World::small`](crate::World::small) or
/// [`World::generate`](crate::World::generate) and give it to a [`Sim`](crate::Sim).
///
/// The functions return the truth, complete and at once: no permissions, no delays, no missing
/// fields. Tests compare their results with it.
#[derive(Clone, Debug, PartialEq)]
pub struct World {
    /// The moment the world was made for. A [`Sim`](crate::Sim) starts its clock here.
    pub(crate) start: Timestamp,
    pub(crate) account: wire::Account,
    pub(crate) root: Id,
    pub(crate) bin: Id,
    pub(crate) me: Id,
    pub(crate) contacts: Table<wire::Contact>,
    pub(crate) workflows: Table<WorkflowRow>,
    pub(crate) statuses: HashMap<Id, (StatusGroup, Id)>,
    pub(crate) custom_fields: Table<wire::CustomField>,
    pub(crate) item_types: Table<wire::CustomItemType>,
    pub(crate) spaces: Table<wire::Space>,
    pub(crate) folders: Table<FolderRow>,
    pub(crate) tasks: Table<TaskRow>,
    pub(crate) dependencies: Table<wire::Dependency>,
    pub(crate) comments: Table<wire::Comment>,
    pub(crate) attachments: Table<AttachmentRow>,
    pub(crate) approvals: Table<wire::Approval>,
    pub(crate) timelogs: Table<wire::Timelog>,
    pub(crate) categories: Table<wire::TimelogCategory>,
    pub(crate) schedules: Table<wire::WorkSchedule>,
    pub(crate) exclusions: Table<ExclusionRow>,
    pub(crate) user_exclusions: Table<wire::UserExclusion>,
    /// Whether any folder has its own access setting.
    pub(crate) restricted: bool,
    pub(crate) last_number: u32,
}

/// The truth, for comparing.
impl World {
    /// The moment this world was made for.
    pub fn start(&self) -> Timestamp {
        self.start
    }

    /// The token's own user.
    pub fn me(&self) -> &Id {
        &self.me
    }

    /// The virtual folder above all spaces.
    pub fn root_folder(&self) -> &Id {
        &self.root
    }

    pub fn recycle_bin(&self) -> &Id {
        &self.bin
    }

    /// With every field that the simulator knows. Deleted tasks are included, erased ones not.
    pub fn task(&self, id: &Id) -> Option<wire::Task> {
        self.tasks.get(id).map(|row| self.full_task(row, TaskField::ALL))
    }

    /// All tasks in order of creation, deleted ones included.
    pub fn tasks(&self) -> Vec<wire::Task> {
        self.tasks.iter().map(|row| self.full_task(row, TaskField::ALL)).collect()
    }

    pub fn folder(&self, id: &Id) -> Option<wire::Folder> {
        self.folders.get(id).map(|row| self.full_folder(row, FolderField::ALL))
    }

    /// All folders, projects and spaces, deleted ones and both virtual folders included.
    pub fn folders(&self) -> Vec<wire::Folder> {
        self.folders.iter().map(|row| self.full_folder(row, FolderField::ALL)).collect()
    }

    pub fn spaces(&self) -> Vec<wire::Space> {
        self.spaces.iter().cloned().collect()
    }

    pub fn dependencies(&self) -> Vec<wire::Dependency> {
        self.dependencies.iter().cloned().collect()
    }

    /// All comments in order of writing.
    pub fn comments(&self) -> Vec<wire::Comment> {
        self.comments.iter().cloned().collect()
    }

    /// All files with all versions.
    pub fn attachments(&self) -> Vec<wire::Attachment> {
        self.attachments.iter().map(|row| row.wire.clone()).collect()
    }

    pub fn attachment_bytes(&self, id: &Id) -> Option<&[u8]> {
        self.attachments.get(id).map(|row| row.bytes.as_slice())
    }

    pub fn timelogs(&self) -> Vec<wire::Timelog> {
        self.timelogs.iter().cloned().collect()
    }

    pub fn approvals(&self) -> Vec<wire::Approval> {
        self.approvals.iter().cloned().collect()
    }

    pub fn contacts(&self) -> Vec<wire::Contact> {
        self.contacts.iter().cloned().collect()
    }

    /// Those of the account and of all spaces.
    pub fn workflows(&self) -> Vec<wire::Workflow> {
        self.workflows.iter().map(|row| row.wire.clone()).collect()
    }

    pub fn custom_fields(&self) -> Vec<wire::CustomField> {
        self.custom_fields.iter().cloned().collect()
    }
}

/// Building and looking up.
impl World {
    pub(crate) fn new_id(&mut self, kind: Kind) -> (Id, u32) {
        self.last_number += 1;
        (Id::new(format!("{PREFIX}{}{:06}", kind.code(), self.last_number)), self.last_number)
    }

    pub(crate) fn add_folder(&mut self, row: FolderRow) {
        for parent in &row.parents {
            if let Some(parent) = self.folders.get_mut(parent) {
                add(&mut parent.children, &row.id);
            }
        }
        self.folders.insert(row);
    }

    pub(crate) fn add_task(&mut self, row: TaskRow) {
        for above in &row.supers {
            if let Some(above) = self.tasks.get_mut(above) {
                add(&mut above.subs, &row.id);
            }
        }
        self.tasks.insert(row);
    }

    pub(crate) fn add_dependency(&mut self, dependency: wire::Dependency) {
        for end in [&dependency.predecessor_id, &dependency.successor_id].into_iter().flatten() {
            if let Some(task) = self.tasks.get_mut(end) {
                add(&mut task.dependencies, &dependency.id);
            }
        }
        self.dependencies.insert(dependency);
    }

    pub(crate) fn remove_dependency(&mut self, id: &Id) -> Option<wire::Dependency> {
        let dependency = self.dependencies.remove(id)?;
        for end in [&dependency.predecessor_id, &dependency.successor_id].into_iter().flatten() {
            if let Some(task) = self.tasks.get_mut(end) {
                task.dependencies.retain(|other| other != id);
            }
        }
        Some(dependency)
    }

    pub(crate) fn add_workflow(&mut self, row: WorkflowRow) {
        for status in row.wire.custom_statuses.iter().flatten() {
            let group = status.group.clone().unwrap_or(StatusGroup::Active);
            self.statuses.insert(status.id.clone(), (group, row.wire.id.clone()));
        }
        self.workflows.insert(row);
    }

    /// The workflow that new tasks in a folder get: its own, or that of the nearest folder above.
    pub(crate) fn workflow_for(&self, folder: &Id) -> Option<&WorkflowRow> {
        let mut next = self.folders.get(folder);
        // As many steps as there can be folders on the way up.
        for _ in 0..self.folders.places() {
            let Some(row) = next else { break };
            if let Some(workflow) = row.workflow.as_ref().and_then(|id| self.workflows.get(id)) {
                return Some(workflow);
            }
            next = row.parents.first().and_then(|id| self.folders.get(id));
        }
        self.workflows.iter().find(|row| row.wire.standard == Some(true))
    }

    /// The highest rank in use.
    pub(crate) fn top_rank(&self) -> u64 {
        self.tasks.iter().map(|task| task.rank).max().unwrap_or(1 << 60)
    }

    /// Checks an id as Wrike does: malformed, of another kind, erased.
    pub(crate) fn check(&self, kind: Kind, id: &Id, quirks: &Quirks) -> Result<(), NetError> {
        match Kind::of(id) {
            None => {
                Err(refuse(400, ErrorCode::InvalidRequest, &format!("Invalid {} ID", kind.name())))
            }
            Some(other) if other != kind => Err(invalid(&format!(
                "{} ID is expected, but this is the ID of a {}",
                kind.name(),
                other.name().to_lowercase()
            ))),
            Some(_) if self.exists(kind, id) => Ok(()),
            Some(_) => Err(gone(kind, quirks)),
        }
    }

    fn exists(&self, kind: Kind, id: &Id) -> bool {
        match kind {
            Kind::Contact => self.contacts.contains(id),
            Kind::Folder => self.folders.contains(id),
            Kind::Task => self.tasks.contains(id),
            Kind::Dependency => self.dependencies.contains(id),
            Kind::Comment => self.comments.contains(id),
            Kind::Attachment => self.attachments.contains(id),
            Kind::Timelog => self.timelogs.contains(id),
            Kind::TimelogCategory => self.categories.contains(id),
            Kind::Workflow => self.workflows.contains(id),
            Kind::Status => self.statuses.contains_key(id),
            Kind::CustomField => self.custom_fields.contains(id),
            Kind::ItemType => self.item_types.contains(id),
            Kind::Approval => self.approvals.contains(id),
            Kind::Schedule => self.schedules.contains(id),
            Kind::Exclusion => self.exclusions.contains(id) || self.user_exclusions.contains(id),
        }
    }

    pub(crate) fn folder_access(&self, id: &Id) -> Access {
        if !self.restricted {
            return Access::Full;
        }
        let Some(row) = self.folders.get(id) else { return Access::Full };
        row.access.unwrap_or_else(|| {
            row.parents.iter().map(|id| self.folder_access(id)).max().unwrap_or(Access::Full)
        })
    }

    /// The best that any of its folders or parent tasks allows.
    pub(crate) fn task_access(&self, row: &TaskRow) -> Access {
        if !self.restricted {
            return Access::Full;
        }
        let above = row.supers.iter().filter_map(|id| self.tasks.get(id));
        let folders = row.parents.iter().map(|id| self.folder_access(id));
        folders.chain(above.map(|task| self.task_access(task))).max().unwrap_or(Access::Full)
    }

    /// The working days that count for a task.
    pub(crate) fn calendar(&self, task: Option<&TaskRow>, quirks: &Quirks) -> Calendar {
        let is_default =
            |row: &&wire::WorkSchedule| row.schedule_type == Some(wire::ScheduleType::Default);
        let person = task
            .filter(|_| quirks.assignee_schedule_applies)
            .filter(|task| task.schedule.is_none() && task.responsibles.len() == 1)
            .and_then(|task| task.responsibles.first());
        let own =
            task.and_then(|task| task.schedule.as_ref()).and_then(|id| self.schedules.get(id));
        let persons = person.and_then(|person| {
            self.schedules.iter().find(|row| row.user_ids.iter().flatten().any(|id| id == person))
        });
        let schedule = own.or(persons).or_else(|| self.schedules.iter().find(is_default));

        let days = schedule.and_then(|row| row.workweek.as_ref()).map(|weeks| {
            weeks.iter().flat_map(|week| week.work_days.iter().flatten().cloned()).collect()
        });
        let days: Vec<_> = days.or_else(|| self.account.work_days.clone()).unwrap_or_default();
        let last = |first: Date, last: Date| {
            // Without this quirk the last day named is the first normal one again.
            if quirks.exclusion_end_included { Some(last) } else { last.yesterday().ok() }
                .filter(|last| *last >= first)
        };
        let mut exceptions: Vec<_> = self
            .exclusions
            .iter()
            .filter(|row| schedule.is_some_and(|schedule| schedule.id == row.schedule))
            .filter_map(|row| {
                Some((row.wire.from_date?, row.wire.to_date?, row.wire.is_work_days?))
            })
            .collect();
        exceptions.extend(
            self.user_exclusions
                .iter()
                .filter(|row| person.is_some() && row.user_id.as_ref() == person)
                .filter_map(|row| Some((row.from_date?, row.to_date?, row.is_work_days?))),
        );
        exceptions.retain_mut(|(first, end, _)| match last(*first, *end) {
            Some(day) => {
                *end = day;
                true
            }
            None => false,
        });
        Calendar {
            week: week_of(&days),
            exceptions,
            weekends: quirks.weekend_work_counts
                && task.is_some_and(|task| task.dates.work_on_weekends == Some(true)),
        }
    }

    /// An item as JSON, for the log.
    pub(crate) fn snapshot(&self, entity: Entity, id: &Id) -> Option<Value> {
        fn json(item: Option<impl serde::Serialize>) -> Option<Value> {
            item.and_then(|item| serde_json::to_value(item).ok())
        }
        match entity {
            Entity::Task => json(self.task(id)),
            Entity::Folder => json(self.folder(id)),
            Entity::Dependency => json(self.dependencies.get(id)),
            Entity::Comment => json(self.comments.get(id)),
            Entity::Attachment => json(self.attachments.get(id).map(|row| &row.wire)),
            Entity::Timelog => json(self.timelogs.get(id)),
        }
    }
}

/// Items as Wrike sends them.
impl World {
    fn plain_task(&self, row: &TaskRow) -> wire::Task {
        wire::Task {
            id: row.id.clone(),
            account_id: Some(self.account.id.clone()),
            title: Some(row.title.clone()),
            status: Some(row.group.clone()),
            custom_status_id: Some(row.status.clone()),
            importance: Some(row.importance.clone()),
            created_date: Some(row.created),
            updated_date: Some(row.updated),
            completed_date: row.completed,
            dates: Some(row.dates.clone()),
            scope: Some(if row.bin.is_some() { ItemScope::RbTask } else { ItemScope::WsTask }),
            permalink: Some(permalink(row.number)),
            priority: Some(format!("00001000{:016x}", row.rank)),
            ..Default::default()
        }
    }

    /// A row of a list: only what was asked for.
    pub(crate) fn listed_task(
        &self,
        row: &TaskRow,
        fields: &[TaskListField],
        plain_text: bool,
    ) -> wire::Task {
        use TaskListField as F;
        let mut task = self.plain_task(row);
        for field in fields {
            match field {
                F::AuthorIds => task.author_ids = Some(row.authors.clone()),
                F::ResponsibleIds => task.responsible_ids = Some(row.responsibles.clone()),
                F::ResponsiblePlaceholderIds => task.responsible_placeholder_ids = Some(vec![]),
                F::FollowerIds => {
                    task.follower_ids = Some(row.followers.clone());
                    task.followed_by_me = Some(row.followers.contains(&self.me));
                }
                F::SharedIds => task.shared_ids = Some(row.shared.clone()),
                F::ParentIds => task.parent_ids = Some(row.parents.clone()),
                F::SuperParentIds => task.super_parent_ids = Some(self.super_parents(row)),
                F::SuperTaskIds => task.super_task_ids = Some(row.supers.clone()),
                F::SubTaskIds => task.sub_task_ids = Some(row.subs.clone()),
                F::DependencyIds => task.dependency_ids = Some(row.dependencies.clone()),
                F::Description => task.description = Some(row.description.clone()),
                F::BriefDescription => {
                    task.brief_description = Some(text::brief(&row.description));
                }
                F::CustomFields => {
                    task.custom_fields = Some(self.field_values(&row.custom_fields, plain_text));
                }
                F::CustomItemTypeId => task.custom_item_type_id = row.item_type.clone(),
                F::Metadata => task.metadata = Some(row.metadata.clone()),
                F::HasAttachments => task.has_attachments = Some(row.attachments > 0),
                F::AttachmentCount => task.attachment_count = Some(row.attachments.into()),
                F::Recurrent => task.recurrent = Some(row.recurrent),
                F::BillingType => task.billing_type = Some(wire::BillingType::NonBillable),
                F::WorkScheduleId => task.work_schedule_id = row.schedule.clone(),
                F::EffortAllocation => task.effort_allocation = Some(no_effort()),
                F::Finance => task.finance = Some(no_finance()),
            }
        }
        task
    }

    /// An item read by id: nearly everything, and the rest on request.
    pub(crate) fn full_task(&self, row: &TaskRow, fields: &[TaskField]) -> wire::Task {
        use TaskField as F;
        use TaskListField as L;
        const ALWAYS: [L; 13] = [
            L::AuthorIds,
            L::ResponsibleIds,
            L::FollowerIds,
            L::SharedIds,
            L::ParentIds,
            L::SuperParentIds,
            L::SuperTaskIds,
            L::SubTaskIds,
            L::DependencyIds,
            L::Description,
            L::BriefDescription,
            L::CustomFields,
            L::Metadata,
        ];
        let mut task = self.listed_task(row, &ALWAYS, false);
        task.has_attachments = Some(row.attachments > 0);
        for field in fields {
            match field {
                F::CascadingFields => task.cascading_field_settings = Some(vec![]),
                F::CustomItemTypeId => task.custom_item_type_id = row.item_type.clone(),
                F::BillingType => task.billing_type = Some(wire::BillingType::NonBillable),
                F::AttachmentCount => task.attachment_count = Some(row.attachments.into()),
                F::WorkScheduleId => task.work_schedule_id = row.schedule.clone(),
                F::ResponsiblePlaceholderIds => task.responsible_placeholder_ids = Some(vec![]),
                F::EffortAllocation => task.effort_allocation = Some(no_effort()),
                F::Recurrent => task.recurrent = Some(row.recurrent),
                F::Finance => task.finance = Some(no_finance()),
            }
        }
        task
    }

    fn super_parents(&self, row: &TaskRow) -> Vec<Id> {
        let mut found = Vec::new();
        for above in row.supers.iter().filter_map(|id| self.tasks.get(id)) {
            for id in above.parents.iter().chain(&self.super_parents(above)) {
                add(&mut found, id);
            }
        }
        found
    }

    pub(crate) fn field_values(
        &self,
        values: &[wire::CustomFieldValue],
        plain_text: bool,
    ) -> Vec<wire::CustomFieldValue> {
        let mut values = values.to_vec();
        if plain_text {
            for value in &mut values {
                let field = self.custom_fields.get(&value.id);
                if field.is_some_and(|field| field.kind == Some(wire::CustomFieldType::Text)) {
                    value.value = value.value.as_deref().map(text::without_tags);
                }
            }
        }
        values
    }

    fn plain_folder(&self, row: &FolderRow) -> wire::Folder {
        wire::Folder {
            id: row.id.clone(),
            account_id: Some(self.account.id.clone()),
            title: Some(row.title.clone()),
            created_date: Some(row.created),
            updated_date: Some(row.updated),
            shared_ids: Some(row.shared.clone()),
            parent_ids: Some(row.parents.clone()),
            child_ids: Some(row.children.clone()),
            scope: Some(row.scope.clone()),
            permalink: Some(permalink(row.number)),
            workflow_id: row.workflow.clone(),
            project: row.project.clone(),
            ..Default::default()
        }
    }

    pub(crate) fn listed_folder(
        &self,
        row: &FolderRow,
        fields: &[FolderListField],
        quirks: &Quirks,
    ) -> wire::Folder {
        use FolderListField as F;
        let mut folder = self.plain_folder(row);
        if quirks.color_in_full_folders {
            folder.color = row.color.clone();
        }
        for field in fields {
            match field {
                F::SuperParentIds => folder.super_parent_ids = Some(vec![]),
                F::Metadata => folder.metadata = quirks.listed_metadata(row),
                F::CustomItemTypeId => folder.custom_item_type_id = row.item_type.clone(),
                F::CustomFields => folder.custom_fields = Some(row.custom_fields.clone()),
                F::CustomColumnIds => folder.custom_column_ids = Some(row.columns.clone()),
                F::ContractType => set_contract_type(&mut folder),
                F::Description => folder.description = Some(row.description.clone()),
                F::AttachmentCount => folder.attachment_count = Some(row.attachments.into()),
                F::HasAttachments => folder.has_attachments = Some(row.attachments > 0),
                F::BriefDescription => {
                    folder.brief_description = Some(text::brief(&row.description));
                }
                F::Space => folder.space = Some(row.is_space),
                F::Finance => set_finance(&mut folder),
            }
        }
        folder
    }

    pub(crate) fn full_folder(&self, row: &FolderRow, fields: &[FolderField]) -> wire::Folder {
        use FolderField as F;
        let mut folder = self.plain_folder(row);
        folder.description = Some(row.description.clone());
        folder.super_parent_ids = Some(vec![]);
        folder.has_attachments = Some(row.attachments > 0);
        folder.metadata = Some(row.metadata.clone());
        folder.custom_fields = Some(row.custom_fields.clone());
        for field in fields {
            match field {
                F::CustomItemTypeId => folder.custom_item_type_id = row.item_type.clone(),
                F::CustomColumnIds => folder.custom_column_ids = Some(row.columns.clone()),
                F::ContractType => set_contract_type(&mut folder),
                F::AttachmentCount => folder.attachment_count = Some(row.attachments.into()),
                F::BriefDescription => {
                    folder.brief_description = Some(text::brief(&row.description));
                }
                F::Finance => set_finance(&mut folder),
            }
        }
        folder
    }

    pub(crate) fn folder_node(&self, row: &FolderRow) -> wire::FolderNode {
        wire::FolderNode {
            id: row.id.clone(),
            title: Some(row.title.clone()),
            color: row.color.clone(),
            child_ids: Some(row.children.clone()),
            scope: Some(row.scope.clone()),
            project: row.project.clone(),
            space: row.is_space.then_some(true),
        }
    }
}

/// The address does not exist, so that nobody opens a stranger's item by accident.
fn permalink(number: u32) -> String {
    format!("https://www.wrike.example/open.htm?id={number}")
}

fn no_effort() -> wire::EffortAllocation {
    wire::EffortAllocation { mode: Some(wire::EffortMode::None), ..Default::default() }
}

fn no_finance() -> wire::Finance {
    wire::Finance {
        planned_cost: Some(0.0),
        actual_cost: Some(0.0),
        planned_fees: Some(0.0),
        actual_fees: Some(0.0),
        currency: Some("EUR".into()),
        ..Default::default()
    }
}

fn set_contract_type(folder: &mut wire::Folder) {
    if let Some(project) = &mut folder.project {
        project.contract_type = Some(wire::BillingType::NonBillable);
    }
}

fn set_finance(folder: &mut wire::Folder) {
    if let Some(project) = &mut folder.project {
        project.finance = Some(wire::Finance { budget: Some(0.0), ..no_finance() });
    }
}

/// Adds an id unless it is there.
pub(crate) fn add(ids: &mut Vec<Id>, id: &Id) {
    if !ids.contains(id) {
        ids.push(id.clone());
    }
}

pub(crate) fn refuse(code: u16, error: ErrorCode, description: &str) -> NetError {
    NetError::Status {
        code,
        error: Some(error),
        description: description.to_owned(),
        retry_after: None,
    }
}

pub(crate) fn invalid(description: &str) -> NetError {
    refuse(400, ErrorCode::InvalidParameter, description)
}

pub(crate) fn not_allowed(description: &str) -> NetError {
    refuse(403, ErrorCode::NotAllowed, description)
}

pub(crate) fn forbidden() -> NetError {
    refuse(403, ErrorCode::AccessForbidden, "Access forbidden")
}

pub(crate) fn gone(kind: Kind, quirks: &Quirks) -> NetError {
    match quirks.gone {
        Gone::NotFound => {
            refuse(404, ErrorCode::ResourceNotFound, &format!("{} not found", kind.name()))
        }
        Gone::InvalidRequest => {
            refuse(400, ErrorCode::InvalidRequest, &format!("Invalid {} ID", kind.name()))
        }
        Gone::Forbidden => forbidden(),
    }
}
