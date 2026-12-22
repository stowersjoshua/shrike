//! A small invented plan and short ways to build others.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::{Date, Weekday, date};
use jiff::tz::TimeZone;
use model::{
    Catalog, Color, Contact, ContactId, Folder, FolderId, FolderKind, Importance, Link, LinkId,
    LinkKind, Property, Schedule, Scope, Sort, Status, StatusGroup, StatusId, SyncState, Task,
    TaskId, TaskSet, ViewSettings, WorkCalendar, Workflow, WorkflowId,
};
use timeline::{Metrics, Plan, Point, RowQuery, Rows, Scale, Scene, Stage, Viewport, layout};

pub const ROOT: FolderId = FolderId(1);
pub const AIRFRAME: FolderId = FolderId(2);
pub const NAVIGATION: FolderId = FolderId(3);

pub const ACTIVE: StatusId = StatusId(1);
pub const DONE: StatusId = StatusId(2);
pub const CANCELED: StatusId = StatusId(3);
pub const DEFERRED: StatusId = StatusId(4);

pub const TODAY: Date = date(2027, 1, 18);

/// A day in 2027.
pub fn day(month: i8, day: i8) -> Date {
    date(2027, month, day)
}

/// Whole days in 2027, given as month and day, both included.
pub fn planned(start: (i8, i8), due: (i8, i8)) -> Schedule {
    let (start, due) = (day(start.0, start.1), day(due.0, due.1));
    let days = std::iter::successors(Some(start), |d| d.tomorrow().ok()).take_while(|d| *d <= due);
    let working = days.filter(|d| d.weekday().to_monday_zero_offset() < 5).count() as i64;
    Schedule::Planned {
        start: start.at(9, 0, 0, 0),
        due: due.at(17, 0, 0, 0),
        duration: working.max(1) * 480,
        work_on_weekends: false,
    }
}

pub fn milestone(month: i8, on: i8) -> Schedule {
    Schedule::Milestone { due: day(month, on).at(17, 0, 0, 0) }
}

pub fn task(id: i64, title: &str, schedule: Schedule) -> Task {
    Task {
        id: TaskId(id),
        title: title.into(),
        status: ACTIVE,
        importance: Importance::Normal,
        schedule,
        assignees: Vec::new(),
        folders: vec![ROOT],
        parents: Vec::new(),
        rank: String::new(),
        author: None,
        created: Timestamp::constant(id * 86_400, 0),
        updated: Timestamp::UNIX_EPOCH,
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

pub trait TaskExt {
    fn within(self, folder: FolderId) -> Self;
    fn below(self, parents: &[i64]) -> Self;
    fn status(self, status: StatusId) -> Self;
    fn by(self, people: &[i64]) -> Self;
}

impl TaskExt for Task {
    fn within(mut self, folder: FolderId) -> Self {
        self.folders = vec![folder];
        self
    }

    /// A pure subtask.
    fn below(mut self, parents: &[i64]) -> Self {
        self.folders.clear();
        self.parents = parents.iter().map(|p| TaskId(*p)).collect();
        self
    }

    fn status(mut self, status: StatusId) -> Self {
        self.status = status;
        self
    }

    fn by(mut self, people: &[i64]) -> Self {
        self.assignees = people.iter().map(|p| ContactId(*p)).collect();
        self
    }
}

pub fn link(id: i64, predecessor: i64, successor: i64, kind: LinkKind, lag_days: i64) -> Link {
    Link {
        id: LinkId(id),
        predecessor: TaskId(predecessor),
        successor: TaskId(successor),
        kind,
        lag: lag_days * 480,
    }
}

pub fn catalog() -> Catalog {
    let folder = |id, title: &str, kind, children| Folder {
        id,
        title: title.into(),
        kind,
        parents: Vec::new(),
        children,
        workflow: None,
        columns: Vec::new(),
        permalink: None,
    };
    let project = |start, end| FolderKind::Project { status: None, start, end, owners: Vec::new() };
    let folders = [
        folder(ROOT, "Harbor Drone", FolderKind::Folder, vec![AIRFRAME, NAVIGATION]),
        folder(AIRFRAME, "Airframe", project(None, Some(day(2, 5))), Vec::new()),
        folder(NAVIGATION, "Navigation", FolderKind::Folder, Vec::new()),
    ];
    let status = |id, name: &str, group| Status {
        id,
        workflow: WorkflowId(1),
        name: name.into(),
        group,
        color: Color::NEUTRAL,
        hidden: false,
    };
    let statuses = [
        status(ACTIVE, "In Progress", StatusGroup::Active),
        status(DONE, "Done", StatusGroup::Completed),
        status(CANCELED, "Dropped", StatusGroup::Canceled),
        status(DEFERRED, "On Hold", StatusGroup::Deferred),
    ];
    let people = ["Mara Okoye", "Theo Brandt", "Ines Sato"];
    let contact = |(at, name): (usize, &&str)| Contact {
        id: ContactId(at as i64 + 1),
        name: (*name).into(),
        initials: String::new(),
        mention_key: String::new(),
        is_group: false,
        active: true,
    };
    let workflow = Workflow {
        id: WorkflowId(1),
        name: "Engineering".into(),
        statuses: statuses.iter().map(|s| s.id).collect(),
    };
    Catalog {
        spaces: vec![ROOT],
        folders: folders.into_iter().map(|f| (f.id, f)).collect(),
        contacts: people.iter().enumerate().map(contact).map(|c| (c.id, c)).collect(),
        statuses: statuses.into_iter().map(|s| (s.id, s)).collect(),
        workflows: HashMap::from([(workflow.id, workflow)]),
        calendar: WorkCalendar::default(),
        ..Catalog::default()
    }
}

/// Two folders, a subtask, a milestone, an unscheduled task and all four kinds of link.
/// January 4, 2027 is a Monday.
pub fn harbor_drone() -> TaskSet {
    let tasks = vec![
        task(1, "Finalize hull tolerances", planned((1, 4), (1, 8))).within(AIRFRAME).by(&[1]),
        task(2, "Machine prototype frame", planned((1, 11), (1, 21))).within(AIRFRAME).by(&[2, 3]),
        task(3, "Seal supplier selected", milestone(1, 29)).within(AIRFRAME),
        task(4, "Sonar driver port", planned((1, 7), (1, 20))).within(NAVIGATION).by(&[3]),
        task(5, "Depth filter tuning", planned((1, 13), (1, 22))).below(&[4]),
        task(6, "Shoreline drift model", planned((1, 14), (1, 28))).within(NAVIGATION),
        task(7, "Write field notes", Schedule::UNSCHEDULED),
        task(8, "Harbor trial dry run", planned((2, 1), (2, 5))),
    ];
    let links = vec![
        link(1, 1, 2, LinkKind::FinishToStart, 0),
        link(2, 4, 6, LinkKind::FinishToStart, 0),
        link(3, 4, 5, LinkKind::StartToStart, 2),
        link(4, 2, 3, LinkKind::FinishToFinish, 0),
        link(5, 8, 6, LinkKind::StartToFinish, 0),
        link(6, 6, 8, LinkKind::FinishToStart, 0),
    ];
    // Link 5 and 6 form a circle, which Wrike would refuse; tests that care remove one.
    TaskSet { generation: 1, tasks, links }
}

pub fn plan(tasks: Vec<Task>, links: Vec<Link>) -> Plan {
    Plan::new(TaskSet { generation: 1, tasks, links }, Arc::new(catalog()))
}

/// Everything, in the order in which it was created. The fixtures give later ids later times.
pub fn everything() -> ViewSettings {
    let sort = Sort::By { property: Property::Created, descending: false };
    ViewSettings { sort, show_completed: true, ..ViewSettings::default() }
}

pub fn query(scope: Scope, settings: &ViewSettings) -> RowQuery<'_> {
    RowQuery { scope, settings, today: TODAY, zone: &UTC, first_weekday: Weekday::Monday }
}

static UTC: TimeZone = TimeZone::UTC;

pub fn list(plan: &Plan) -> Rows {
    let mut rows = Rows::new();
    rows.refresh(plan, &query(Scope::Folder(ROOT), &everything()));
    rows
}

pub const METRICS: Metrics = Metrics::COMPACT;

/// Everything a widget keeps, for tests that drive it like one.
pub struct Screen {
    pub plan: Plan,
    pub rows: Rows,
    pub scale: Scale,
    pub view: Viewport,
    pub scene: Scene,
    pub selected: HashSet<TaskId>,
}

impl Screen {
    /// January 4, 2027 at the left edge, 16 pixels per day.
    pub fn new(plan: Plan) -> Self {
        let rows = list(&plan);
        let first = f64::from(timeline::day_number(day(1, 4)));
        let mut screen = Self {
            plan,
            rows,
            scale: Scale::new(16.0, first, 0.0),
            view: Viewport { width: 800.0, height: 400.0, scroll: 0.0 },
            scene: Scene::default(),
            selected: HashSet::new(),
        };
        screen.draw(None);
        screen
    }

    pub fn draw(&mut self, preview: Option<&timeline::Preview>) {
        self.scene = layout(&self.rows, self.scale, self.view, &METRICS, TODAY, preview);
    }

    pub fn stage(&self) -> Stage<'_> {
        Stage {
            plan: &self.plan,
            rows: &self.rows,
            scale: self.scale,
            view: self.view,
            metrics: &METRICS,
            scene: &self.scene,
            selected: &self.selected,
        }
    }

    /// The middle of a day in the row of a task.
    pub fn at(&self, id: i64, date: Date) -> Point {
        let row = self.rows.rows_of(TaskId(id)).next().unwrap_or(usize::MAX);
        let x = self.scale.x_of(f64::from(timeline::day_number(date)) + 0.5);
        Point { x, y: (row as f64 + 0.5) * METRICS.row_height - self.view.scroll }
    }
}
