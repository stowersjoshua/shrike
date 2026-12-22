//! What every world starts with, and new rows with sensible defaults.

use std::collections::HashMap;

use api::Id;
use api::wire::{self, CustomFieldType as FieldType, ItemScope, StatusGroup, WeekDay};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use crate::table::Table;
use crate::world::{FolderRow, Kind, TaskRow, WorkflowRow, World};

/// Every type of custom field, with a title.
pub(crate) const FIELD_TYPES: [(FieldType, &str); 13] = [
    (FieldType::Text, "Remarks"),
    (FieldType::DropDown, "Stage"),
    (FieldType::Multiple, "Materials"),
    (FieldType::Numeric, "Pieces"),
    (FieldType::Currency, "Cost"),
    (FieldType::Percentage, "Share"),
    (FieldType::Date, "Delivery"),
    (FieldType::Duration, "Drying time"),
    (FieldType::Checkbox, "Inspected"),
    (FieldType::Contacts, "Helpers"),
    (FieldType::CalculatedNumeric, "Total"),
    (FieldType::CalculatedDate, "Ready on"),
    (FieldType::LinkToDatabase, "Supplier"),
];

pub(crate) const STAGES: [&str; 4] = ["Idea", "Ready", "Under way", "Checked"];
pub(crate) const MATERIALS: [&str; 5] = ["Oak", "Pine", "Brass", "Canvas", "2\" pipe"];

/// Table A of the research document.
pub(crate) const COLORS: [(&str, &str); 14] = [
    ("Brown", "#795548"),
    ("Red", "#E91E63"),
    ("Purple", "#9C27B0"),
    ("Indigo", "#673AB7"),
    ("DarkBlue", "#3F51B5"),
    ("Blue", "#2196F3"),
    ("Turquoise", "#00BCD4"),
    ("DarkCyan", "#009688"),
    ("Green", "#8BC34A"),
    ("YellowGreen", "#CDDC39"),
    ("Yellow", "#FFEB3B"),
    ("Orange", "#FF9800"),
    ("Gray", "#9E9E9E"),
    ("DarkRed", "#F44336"),
];

const OFFICE_DAYS: [WeekDay; 5] =
    [WeekDay::Monday, WeekDay::Tuesday, WeekDay::Wednesday, WeekDay::Thursday, WeekDay::Friday];

pub(crate) type StatusPlan<'a> = (&'a str, &'a str, StatusGroup);

const STANDARD_STATUSES: [StatusPlan<'static>; 5] = [
    ("New", "Blue", StatusGroup::Active),
    ("In progress", "Turquoise", StatusGroup::Active),
    ("Completed", "Green", StatusGroup::Completed),
    ("On hold", "Gray", StatusGroup::Deferred),
    ("Cancelled", "Brown", StatusGroup::Cancelled),
];

impl World {
    /// An account with its own user, the two virtual folders, a workflow and a work schedule.
    pub(crate) fn base(start: Timestamp, me: (&str, &str)) -> Self {
        let created = days_before(start, 400);
        let mut world = Self {
            start: whole(start),
            account: wire::Account {
                id: Id::from("IEASIMUL"),
                name: Some("Invented Works".into()),
                date_format: Some("dd/MM/yyyy".into()),
                first_day_of_week: Some(WeekDay::Monday),
                work_days: Some(OFFICE_DAYS.to_vec()),
                created_date: Some(created),
                joined_date: Some(created),
                ..Default::default()
            },
            root: Id::default(),
            bin: Id::default(),
            me: Id::default(),
            contacts: Table::default(),
            workflows: Table::default(),
            statuses: HashMap::new(),
            custom_fields: Table::default(),
            item_types: Table::default(),
            spaces: Table::default(),
            folders: Table::default(),
            tasks: Table::default(),
            dependencies: Table::default(),
            comments: Table::default(),
            attachments: Table::default(),
            approvals: Table::default(),
            timelogs: Table::default(),
            categories: Table::default(),
            schedules: Table::default(),
            exclusions: Table::default(),
            user_exclusions: Table::default(),
            restricted: false,
            last_number: 100,
        };
        world.me = world.add_person(me.0, me.1);
        if let Some(contact) = world.contacts.iter_mut().next() {
            contact.me = Some(true);
        }
        let mut root = world.new_folder("Root", &[], created);
        root.scope = ItemScope::WsRoot;
        let mut bin = world.new_folder("Recycle Bin", &[], created);
        bin.scope = ItemScope::RbRoot;
        (world.root, world.bin) = (root.id.clone(), bin.id.clone());
        world.account.root_folder_id = Some(root.id.clone());
        world.account.recycle_bin_id = Some(bin.id.clone());
        world.add_folder(root);
        world.add_folder(bin);
        world.add_statuses(None, "Default workflow", &STANDARD_STATUSES);
        if let Some(row) = world.workflows.iter_mut().next() {
            row.wire.standard = Some(true);
        }
        world.add_schedule("Office", wire::ScheduleType::Default, &OFFICE_DAYS, &[]);
        world
    }

    pub(crate) fn add_person(&mut self, first: &str, last: &str) -> Id {
        let (id, _) = self.new_id(Kind::Contact);
        let email = format!("{}.{}@example.com", first.to_lowercase(), last.to_lowercase());
        self.contacts.insert(wire::Contact {
            id: id.clone(),
            first_name: Some(first.into()),
            last_name: Some(last.into()),
            kind: Some(wire::ContactType::Person),
            profiles: Some(vec![wire::Profile {
                account_id: self.account.id.clone(),
                email: Some(email.clone()),
                role: Some(wire::UserRole::User),
                external: Some(false),
                admin: Some(false),
                owner: Some(false),
                active: Some(true),
            }]),
            timezone: Some("Europe/Lisbon".into()),
            locale: Some("en".into()),
            deleted: Some(false),
            primary_email: Some(email),
            metadata: Some(vec![]),
            custom_fields: Some(vec![]),
            ..Default::default()
        });
        id
    }

    pub(crate) fn add_group(&mut self, title: &str, members: &[Id]) -> Id {
        let (id, _) = self.new_id(Kind::Contact);
        self.contacts.insert(wire::Contact {
            id: id.clone(),
            first_name: Some(title.into()),
            last_name: Some(String::new()),
            kind: Some(wire::ContactType::Group),
            profiles: Some(vec![]),
            deleted: Some(false),
            member_ids: Some(members.to_vec()),
            metadata: Some(vec![]),
            custom_fields: Some(vec![]),
            ..Default::default()
        });
        id
    }

    /// Returns the ids of the statuses.
    pub(crate) fn add_statuses(
        &mut self,
        space: Option<&Id>,
        name: &str,
        statuses: &[StatusPlan<'_>],
    ) -> Vec<Id> {
        let (id, _) = self.new_id(Kind::Workflow);
        let mut groups = Vec::new();
        let statuses: Vec<_> = statuses
            .iter()
            .map(|(name, color, group)| {
                let is_first = !groups.contains(group);
                groups.push(group.clone());
                wire::CustomStatus {
                    id: self.new_id(Kind::Status).0,
                    name: Some((*name).into()),
                    standard_name: Some(false),
                    color: Some((*color).into()),
                    standard: Some(is_first),
                    group: Some(group.clone()),
                    hidden: Some(false),
                }
            })
            .collect();
        let ids = statuses.iter().map(|status| status.id.clone()).collect();
        let wire = wire::Workflow {
            id: id.clone(),
            name: Some(name.into()),
            description: Some(String::new()),
            standard: Some(false),
            hidden: Some(false),
            custom_statuses: Some(statuses),
        };
        self.add_workflow(WorkflowRow { space: space.cloned(), wire });
        if let Some(folder) = space.and_then(|space| self.folders.get_mut(space)) {
            folder.workflow = Some(id.clone());
        }
        if let Some(space) = space.and_then(|space| self.spaces.get_mut(space)) {
            space.default_task_workflow_id = Some(id.clone());
            space.default_project_workflow_id = Some(id.clone());
            space.suggested_task_workflow_ids = Some(vec![id.clone()]);
            space.suggested_project_workflow_ids = Some(vec![id]);
        }
        ids
    }

    pub(crate) fn add_schedule(
        &mut self,
        title: &str,
        kind: wire::ScheduleType,
        days: &[WeekDay],
        users: &[Id],
    ) -> Id {
        let (id, _) = self.new_id(Kind::Schedule);
        for user in users {
            if let Some(contact) = self.contacts.get_mut(user) {
                contact.work_schedule_id = Some(id.clone());
            }
        }
        self.schedules.insert(wire::WorkSchedule {
            id: id.clone(),
            title: Some(title.into()),
            schedule_type: Some(kind),
            workweek: Some(vec![wire::WorkWeek {
                work_days: Some(days.to_vec()),
                capacity_minutes: Some(480),
            }]),
            user_ids: Some(users.to_vec()),
        });
        id
    }

    /// A field with the settings that its type needs.
    pub(crate) fn add_custom_field(
        &mut self,
        title: &str,
        kind: FieldType,
        space: Option<&Id>,
    ) -> Id {
        let (id, _) = self.new_id(Kind::CustomField);
        let options: &[&str] = match kind {
            FieldType::DropDown => &STAGES,
            FieldType::Multiple => &MATERIALS,
            _ => &[],
        };
        let options: Vec<String> = options.iter().map(|&option| option.to_owned()).collect();
        let read_only = matches!(
            kind,
            FieldType::CalculatedNumeric | FieldType::CalculatedDate | FieldType::LinkToDatabase
        );
        let has_decimals =
            matches!(kind, FieldType::Numeric | FieldType::Currency | FieldType::Percentage);
        let settings = wire::CustomFieldSettings {
            read_only: Some(read_only),
            inheritance_type: Some(wire::InheritanceType::All),
            applicable_entity_types: Some(vec![wire::EntityType::WorkItem]),
            decimal_places: has_decimals.then_some(2),
            currency: (kind == FieldType::Currency).then(|| "EUR".into()),
            allow_other_values: (kind == FieldType::DropDown).then_some(false),
            allow_time: (kind == FieldType::Date).then_some(false),
            options: (!options.is_empty()).then(|| {
                let colors = COLORS.iter().cycle();
                options
                    .iter()
                    .zip(colors)
                    .map(|(option, (color, _))| wire::CustomFieldOption {
                        value: option.clone(),
                        color: Some((*color).into()),
                    })
                    .collect()
            }),
            values: (!options.is_empty()).then_some(options),
            ..Default::default()
        };
        self.custom_fields.insert(wire::CustomField {
            id: id.clone(),
            account_id: Some(self.account.id.clone()),
            title: Some(title.into()),
            kind: Some(kind),
            space_id: space.cloned(),
            archived: Some(false),
            settings: Some(settings),
            ..Default::default()
        });
        id
    }

    /// A folder that is not in the world yet.
    pub(crate) fn new_folder(&mut self, title: &str, parents: &[Id], at: Timestamp) -> FolderRow {
        let (id, number) = self.new_id(Kind::Folder);
        FolderRow {
            id,
            number,
            title: title.into(),
            description: String::new(),
            color: None,
            created: whole(at),
            updated: whole(at),
            parents: parents.to_vec(),
            children: Vec::new(),
            shared: vec![self.me.clone()],
            scope: ItemScope::WsFolder,
            old_parents: Vec::new(),
            workflow: None,
            metadata: Vec::new(),
            custom_fields: Vec::new(),
            columns: Vec::new(),
            item_type: None,
            project: None,
            is_space: false,
            attachments: 0,
            access: None,
        }
    }

    pub(crate) fn add_space(&mut self, title: &str, members: &[Id], at: Timestamp) -> Id {
        let root = self.root.clone();
        let mut row = self.new_folder(title, &[root], at);
        row.is_space = true;
        row.shared = members.to_vec();
        let id = row.id.clone();
        self.add_folder(row);
        self.spaces.insert(wire::Space {
            id: id.clone(),
            title: Some(title.into()),
            access_type: Some(wire::SpaceAccess::Private),
            archived: Some(false),
            description: Some(String::new()),
            members: Some(
                members
                    .iter()
                    .map(|member| wire::SpaceMember {
                        id: member.clone(),
                        access_role_id: None,
                        is_manager: Some(*member == self.me),
                    })
                    .collect(),
            ),
            ..Default::default()
        });
        id
    }

    /// A task that is not in the world yet: unscheduled, without a home, first in the order.
    pub(crate) fn new_task(&mut self, title: &str, author: &Id, at: Timestamp) -> TaskRow {
        let (id, number) = self.new_id(Kind::Task);
        TaskRow {
            id,
            number,
            title: title.into(),
            description: String::new(),
            status: Id::default(),
            group: StatusGroup::Active,
            importance: wire::Importance::Normal,
            created: whole(at),
            updated: whole(at),
            completed: None,
            dates: wire::TaskDates { kind: Some(wire::DatesType::Backlog), ..Default::default() },
            rank: 0,
            parents: Vec::new(),
            supers: Vec::new(),
            subs: Vec::new(),
            dependencies: Vec::new(),
            shared: vec![author.clone()],
            authors: vec![author.clone()],
            responsibles: Vec::new(),
            followers: vec![author.clone()],
            metadata: Vec::new(),
            custom_fields: Vec::new(),
            item_type: None,
            schedule: None,
            recurrent: false,
            attachments: 0,
            bin: None,
        }
    }

    /// Sets a status that exists, and the completion date that goes with it.
    pub(crate) fn set_status(&self, task: &mut TaskRow, status: &Id, at: Timestamp) {
        let Some((group, _)) = self.statuses.get(status) else { return };
        if *group == StatusGroup::Completed {
            task.completed = task.completed.or(Some(whole(at)));
        } else {
            task.completed = None;
        }
        (task.status, task.group) = (status.clone(), group.clone());
    }

    /// The status that a new task in this folder gets.
    pub(crate) fn first_status(&self, folder: &Id) -> Option<Id> {
        let statuses = self.workflow_for(folder)?.wire.custom_statuses.as_ref()?;
        let active = |status: &&wire::CustomStatus| status.group == Some(StatusGroup::Active);
        statuses.iter().find(active).or(statuses.first()).map(|status| status.id.clone())
    }

    pub(crate) fn new_attachment(
        &mut self,
        name: &str,
        author: &Id,
        bytes: &[u8],
        at: Timestamp,
    ) -> wire::Attachment {
        let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_lowercase());
        let content_type = match extension.as_deref() {
            Some("txt" | "md") => "text/plain",
            Some("csv") => "text/csv",
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("pdf") => "application/pdf",
            _ => "application/octet-stream",
        };
        let id = self.new_id(Kind::Attachment).0;
        wire::Attachment {
            author_id: Some(author.clone()),
            name: Some(name.into()),
            created_date: Some(whole(at)),
            version: Some(1),
            kind: Some(wire::AttachmentType::Wrike),
            content_type: Some(content_type.into()),
            size: i64::try_from(bytes.len()).ok(),
            origin_version_id: Some(id.clone()),
            id,
            ..Default::default()
        }
    }
}

/// Wrike keeps whole seconds.
pub(crate) fn whole(at: Timestamp) -> Timestamp {
    Timestamp::from_second(at.as_second()).unwrap_or(at)
}

pub(crate) fn seconds_before(at: Timestamp, seconds: i64) -> Timestamp {
    Timestamp::from_second(at.as_second() - seconds).unwrap_or(at)
}

pub(crate) fn days_before(at: Timestamp, days: i64) -> Timestamp {
    seconds_before(at, days * 86_400)
}

pub(crate) fn utc_date(at: Timestamp) -> Date {
    at.to_zoned_datetime(TimeZone::UTC).date()
}
