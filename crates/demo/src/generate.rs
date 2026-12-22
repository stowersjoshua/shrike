//! Many plausible tasks for measuring large views.

use std::collections::BTreeMap;

use jiff::civil::Date;
use model::{
    ContactId, FieldValue, Folder, FolderKind, Importance, LinkKind, MINUTES_PER_DAY, Schedule,
    StatusGroup, StatusId, SyncState, Task, TaskId,
};

use crate::builder::{Builder, When, permalink};
use crate::known::{fields, folders, statuses as s};

/// Generated tasks have ids from here on.
const FIRST: i64 = 100_000;
/// Every group is one parent task with its subtasks.
const GROUP: usize = 12;

const ACTIONS: [&str; 16] = [
    "Inspect",
    "Replace",
    "Calibrate",
    "Document",
    "Test",
    "Order",
    "Install",
    "Review",
    "Clean",
    "Measure",
    "Repair",
    "Label",
    "Rewire",
    "Paint",
    "Pack",
    "Compare",
];
const THINGS: [&str; 16] = [
    "thruster",
    "battery pack",
    "sonar head",
    "mooring line",
    "depth sensor",
    "antenna mast",
    "hull seam",
    "cable gland",
    "charging dock",
    "tide gauge",
    "winch",
    "camera housing",
    "control box",
    "propeller",
    "launch ramp",
    "marker buoy",
];
const PLACES: [&str; 12] = [
    "north quay",
    "south quay",
    "boat 1",
    "boat 2",
    "boat 3",
    "the river mouth",
    "the ferry berth",
    "the workshop",
    "the shore station",
    "the outer buoy",
    "the test tank",
    "the slipway",
];

/// SplitMix64: small, and the same on every machine and in every version.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u32) -> u32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        u32::try_from((z ^ (z >> 31)) % u64::from(limit.max(1))).unwrap_or(0)
    }

    fn day(&mut self, from: i32, to: i32) -> i32 {
        from + i32::try_from(self.below((to - from).unsigned_abs())).unwrap_or(0)
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(u32::try_from(from.len()).unwrap_or(1)) as usize]
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}

pub(crate) fn fill(b: &mut Builder, count: usize) {
    add_project(b);
    let mut random = Random(2027);
    let mut parent = None;
    let mut previous: Option<TaskId> = None;
    let mut group_start = 0;
    for (n, id) in (FIRST..).map(TaskId).take(count).enumerate() {
        let is_parent = n % GROUP == 0;
        if is_parent {
            // Three years, one of them in the past.
            group_start = random.day(-365, 700);
            parent = Some(id);
            previous = None;
        }
        let when = match random.below(20) {
            _ if is_parent => When::Span(group_start, 45),
            0 => When::Never,
            1 => When::Point(group_start + random.day(20, 45)),
            _ => When::Span(group_start + random.day(0, 30), random.day(1, 16)),
        };
        let schedule = b.schedule(when);
        let status = status(&mut random, schedule.due(), b.day(0));
        let title = if is_parent {
            format!("Overhaul {} {}", random.pick(&PLACES), n / GROUP + 1)
        } else {
            let (action, thing) = (random.pick(&ACTIONS), random.pick(&THINGS));
            format!("{action} the {thing} at {}", random.pick(&PLACES))
        };
        let task = task(b, &mut random, id, title, status, schedule);
        let task = match parent {
            Some(parent) if !is_parent => Task { parents: vec![parent], folders: vec![], ..task },
            _ => task,
        };
        let linkable = matches!(schedule, Schedule::Planned { .. }) && !is_parent;
        b.insert(task);
        if linkable {
            if let Some(previous) = previous.filter(|_| random.chance(50)) {
                let kind = match random.below(12) {
                    0 => LinkKind::StartToStart,
                    1 => LinkKind::FinishToFinish,
                    2 => LinkKind::StartToFinish,
                    _ => LinkKind::FinishToStart,
                };
                let lag = if random.chance(20) { i64::from(random.day(-2, 5)) } else { 0 };
                b.link_as(previous, id, kind, lag);
            }
            previous = Some(id);
        }
    }
}

fn status(random: &mut Random, due: Option<Date>, today: Date) -> StatusId {
    let past = due.is_some_and(|due| due < today);
    match random.below(100) {
        0..=2 => s::CANCELED,
        3..=4 => s::ON_HOLD,
        5..=94 if past => s::DONE,
        5..=30 => s::READY,
        31..=50 => s::IN_PROGRESS,
        51..=58 => s::IN_REVIEW,
        59..=62 => s::BLOCKED,
        _ => s::BACKLOG,
    }
}

fn task(
    b: &Builder,
    random: &mut Random,
    id: TaskId,
    title: String,
    status: StatusId,
    schedule: Schedule,
) -> Task {
    let people = [0, 1, 1, 1, 1, 2, 2, 3];
    let mut assignees: Vec<ContactId> = Vec::new();
    for _ in 0..random.pick(&people) {
        let person = ContactId(i64::from(random.below(30)) + 1);
        if !assignees.contains(&person) {
            assignees.push(person);
        }
    }
    let mut values = BTreeMap::new();
    let subsystem = random.pick(&["Hull", "Sensors", "Console", "Propulsion", "Power"]);
    values.insert(fields::SUBSYSTEM, FieldValue::Choice(subsystem.to_owned()));
    if random.chance(30) {
        let budget = random.below(500) * 10;
        values.insert(fields::BUDGET, FieldValue::Number(budget.to_string()));
    }
    if random.chance(20) {
        let minutes = i64::from(random.below(16) + 1) * MINUTES_PER_DAY / 16;
        values.insert(fields::BENCH_TIME, FieldValue::Duration(minutes));
    }
    let created = b.past(random.day(-500, -30), 9, 0);
    let updated = b.past(random.day(-30, 0), 12, 0);
    let done = b.catalog.status_group(status) == StatusGroup::Completed;
    Task {
        id,
        title,
        status,
        importance: match random.below(10) {
            0 => Importance::High,
            1 => Importance::Low,
            _ => Importance::Normal,
        },
        schedule,
        author: assignees.first().copied(),
        assignees,
        folders: vec![folders::GENERATED],
        parents: Vec::new(),
        rank: String::new(),
        created,
        updated,
        completed: done.then_some(updated),
        fields: values,
        item_type: None,
        attachment_count: 0,
        comment_count: 0,
        recurring: random.chance(2),
        permalink: Some(permalink(id.0)),
        sync: SyncState::Synced,
    }
}

fn add_project(b: &mut Builder) {
    let id = folders::GENERATED;
    let folder = Folder {
        id,
        title: "Fleet overhaul".to_owned(),
        kind: FolderKind::Project {
            status: Some(s::IN_PROGRESS),
            start: Some(b.day(-365)),
            end: Some(b.day(745)),
            owners: Vec::new(),
        },
        parents: vec![folders::PROGRAMS],
        children: Vec::new(),
        workflow: Some(s::ENGINEERING),
        columns: vec![fields::SUBSYSTEM, fields::BUDGET, fields::BENCH_TIME],
        permalink: Some(permalink(9000 + id.0)),
    };
    b.catalog.folders.insert(id, folder);
    if let Some(programs) = b.catalog.folders.get_mut(&folders::PROGRAMS) {
        programs.children.push(id);
    }
}
