//! Invented tasks for the tests of this crate.

use std::collections::{BTreeMap, HashMap};

use jiff::Timestamp;
use jiff::civil::{Date, Weekday, date};
use jiff::tz::TimeZone;
use model::calendar::add_days;
use model::query::Context;
use model::{
    Catalog, Color, Contact, ContactId, Field, FieldId, FieldKind, FieldOption, FieldValue, Folder,
    FolderId, FolderKind, Importance, Schedule, Status, StatusGroup, StatusId, SyncState, Task,
    TaskId, WorkCalendar, Workflow, WorkflowId,
};

/// A Monday.
pub const TODAY: Date = date(2027, 1, 18);
pub const ME: ContactId = ContactId(1);

pub const NEW: StatusId = StatusId(1);
pub const DOING: StatusId = StatusId(2);
pub const ON_HOLD: StatusId = StatusId(3);
pub const DONE: StatusId = StatusId(4);
pub const CANCELED: StatusId = StatusId(5);
pub const RETIRED: StatusId = StatusId(6);
pub const FOREIGN: StatusId = StatusId(11);

pub const TEAM: FieldId = FieldId(1);
pub const COST: FieldId = FieldId(2);

pub fn catalog() -> Catalog {
    use StatusGroup::{Active, Canceled, Completed, Deferred};
    let mut statuses = HashMap::new();
    let mut status = |id: StatusId, workflow, name: &str, group, hidden| {
        let status = Status {
            id,
            workflow: WorkflowId(workflow),
            name: name.to_owned(),
            group,
            color: Color(0x3584e4),
            hidden,
        };
        statuses.insert(id, status);
        id
    };
    let main = vec![
        status(NEW, 1, "New", Active, false),
        status(DOING, 1, "In progress", Active, false),
        status(RETIRED, 1, "Triage", Active, true),
        status(ON_HOLD, 1, "On hold", Deferred, false),
        status(DONE, 1, "Done", Completed, false),
        status(CANCELED, 1, "Canceled", Canceled, false),
    ];
    let other = vec![status(FOREIGN, 2, "Drafting", Active, false)];
    let workflow = |id, statuses| {
        let id = WorkflowId(id);
        (id, Workflow { id, name: format!("Workflow {}", id.0), statuses })
    };
    let people = ["Mara Lind", "Émile Roy", "anton Berg", "Zoe Park", "Ida Holm"];
    let contacts = (1..).zip(people).map(|(id, name)| {
        let id = ContactId(id);
        let contact = Contact {
            id,
            name: name.to_owned(),
            initials: name.chars().take(1).collect::<String>().to_uppercase(),
            mention_key: format!("K{}", id.0),
            is_group: false,
            active: true,
        };
        (id, contact)
    });
    let option = |value: &str| FieldOption { value: value.to_owned(), color: None };
    let options = vec![option("Sensors"), option("Hull"), option("Console")];
    let field =
        |id, title: &str, kind| (id, Field { id, title: title.to_owned(), kind, read_only: false });
    let folder = |id, title: &str, parents: &[i64], children: &[i64], workflow| {
        let folder = Folder {
            id: FolderId(id),
            title: title.to_owned(),
            kind: if parents.is_empty() { FolderKind::Space } else { FolderKind::Folder },
            parents: parents.iter().copied().map(FolderId).collect(),
            children: children.iter().copied().map(FolderId).collect(),
            workflow,
            columns: Vec::new(),
            permalink: None,
        };
        (folder.id, folder)
    };
    Catalog {
        spaces: vec![FolderId(1)],
        folders: HashMap::from([
            folder(1, "Field Robotics", &[], &[2, 3], Some(WorkflowId(1))),
            folder(2, "Harbor Drone", &[1, 3], &[3], None),
            // In a cycle with its parent.
            folder(3, "Sea trials", &[2], &[2], None),
        ]),
        contacts: contacts.collect(),
        statuses,
        workflows: HashMap::from([workflow(1, main), workflow(2, other)]),
        fields: HashMap::from([
            field(TEAM, "Subsystem", FieldKind::Dropdown { options, allow_other: true }),
            field(COST, "Cost", FieldKind::Number { decimals: 2, thousands: true }),
        ]),
        me: Some(ME),
        ..Catalog::default()
    }
}

static UTC: TimeZone = TimeZone::UTC;

pub fn context(catalog: &Catalog) -> Context<'_> {
    Context { catalog, today: TODAY, zone: &UTC, first_weekday: Weekday::Monday }
}

/// A plain active task without dates.
pub fn task(id: i64) -> Task {
    let created = Timestamp::constant(1_800_000_000 + id, 0);
    Task {
        id: TaskId(id),
        title: format!("Task {id}"),
        status: NEW,
        importance: Importance::Normal,
        schedule: Schedule::UNSCHEDULED,
        assignees: Vec::new(),
        folders: vec![FolderId(2)],
        parents: Vec::new(),
        // Later ids come later in the manual order.
        rank: format!("{:024x}", 1_000_000_000 - id * 256),
        author: None,
        created,
        updated: created,
        completed: None,
        fields: BTreeMap::new(),
        item_type: None,
        attachment_count: 0,
        comment_count: 0,
        recurring: false,
        permalink: None,
        sync: SyncState::Synced,
    }
}

pub fn due(day: Date) -> Schedule {
    WorkCalendar::default().set_due(Schedule::UNSCHEDULED, Some(day))
}

/// Random numbers that are the same in every run.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub fn below(&mut self, limit: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 1).cast_signed() % limit
    }
}

/// Tasks of every kind: about half are subtasks, some with two parents, and values are missing
/// or repeated often.
pub fn tasks(count: i64, seed: u64) -> Vec<Task> {
    let mut random = Random::new(seed);
    let words = ["Hull", "sonar", "Élan", "driver", "Port", "test", "drift", "model", "chart"];
    let plan = WorkCalendar::default();
    let make = |id: i64| {
        let r = &mut random;
        let mut word = || words[usize::try_from(r.below(9)).unwrap_or(0)];
        let mut task = Task { title: format!("{} {} {}", word(), word(), id % 40), ..task(id) };
        task.status = [NEW, DOING, DOING, ON_HOLD, DONE, CANCELED, FOREIGN]
            [usize::try_from(r.below(7)).unwrap_or(0)];
        task.importance = [Importance::Low, Importance::Normal, Importance::High]
            [usize::try_from(r.below(3)).unwrap_or(0)];
        task.rank = format!("{:024x}", r.below(count * 4) * 0x1_0000);
        let start = add_days(TODAY, r.below(200) - 100);
        task.schedule = match r.below(5) {
            0 => Schedule::UNSCHEDULED,
            1 => Schedule::Milestone { due: start.at(17, 0, 0, 0) },
            _ => plan.plan(start, add_days(start, r.below(20)), false),
        };
        task.assignees = (0..r.below(3)).map(|_| ContactId(1 + r.below(5))).collect();
        task.assignees.dedup();
        if r.below(3) > 0 {
            let choice = ["Hull", "Sensors", "Console", "Other"];
            let choice = choice[usize::try_from(r.below(4)).unwrap_or(0)];
            task.fields.insert(TEAM, FieldValue::Choice(choice.to_owned()));
        }
        if r.below(3) > 0 {
            let text = format!("{}.{}", r.below(3_000) - 500, r.below(100));
            task.fields.insert(COST, FieldValue::Number(text));
        }
        // Three levels: every 16th task is above the other multiples of 4, and those above the rest.
        let above = if id % 4 == 0 { 16 } else { 4 };
        if id % 16 != 0 && id > above {
            let parents = (0..r.below(3)).map(|_| above * (1 + r.below((id - 1) / above)));
            task.parents = parents.map(TaskId).collect();
            task.parents.dedup();
        }
        task
    };
    (1..=count).map(make).collect()
}
