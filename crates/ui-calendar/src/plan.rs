//! The tasks of the scope as the calendar shows them, worked out once per change. No GTK.

use std::collections::{HashMap, HashSet};

use model::{
    Color, Condition, ContactId, Schedule, StatusGroup, SyncState, Task, TaskId, Test,
    ViewSettings, WorkCalendar, query,
};

use crate::layout::{Day, Days, Lanes, Span};

/// What is drawn of a task.
#[derive(Clone, Debug)]
pub struct Entry {
    pub task: TaskId,
    pub title: String,
    pub status: String,
    pub color: Color,
    pub schedule: Schedule,
    pub people: Vec<ContactId>,
    /// Has subtasks, which are bars of their own.
    pub is_parent: bool,
    /// Completed or canceled.
    pub is_closed: bool,
    pub is_overdue: bool,
    pub sync: SyncState,
}

/// Everything the grid and the list beside it show.
#[derive(Clone, Debug)]
pub struct Plan {
    /// Tasks with dates. Their positions are the ones of [`Plan::spans`].
    pub entries: Vec<Entry>,
    pub spans: Vec<Span>,
    pub lanes: Lanes,
    pub undated: Vec<Entry>,
    index: HashMap<TaskId, usize>,
    pub days: Days,
    pub today: Day,
    pub calendar: WorkCalendar,
}

impl Plan {
    pub fn empty(days: Days, today: Day) -> Self {
        Self {
            entries: Vec::new(),
            spans: Vec::new(),
            lanes: Lanes::default(),
            undated: Vec::new(),
            index: HashMap::new(),
            days,
            today,
            calendar: WorkCalendar::default(),
        }
    }

    pub fn new(tasks: &[Task], settings: &ViewSettings, days: Days, cx: &query::Context) -> Self {
        let mut filter = settings.filter.clone();
        if !settings.show_completed {
            let closed = vec![StatusGroup::Completed, StatusGroup::Canceled];
            let test = Test::StatusGroupIn(closed);
            filter.conditions.push(Condition { negate: true, test });
        }
        let mut found = query::filter(tasks, &filter, cx);
        // Decides the order of bars that begin on the same day, and of the list.
        query::sort(tasks, &mut found, settings.sort, cx);

        let parents: HashSet<TaskId> =
            tasks.iter().flat_map(|task| task.parents.iter().copied()).collect();
        let mut plan = Self::empty(days, days.number(cx.today));
        plan.calendar = cx.catalog.calendar.clone();
        for task in found.into_iter().map(|at| &tasks[at]) {
            let entry = entry(task, parents.contains(&task.id), cx);
            let Some((first, last)) = task.schedule.span() else {
                plan.undated.push(entry);
                continue;
            };
            let (first, last) = (days.number(first), days.number(last));
            // Imported tasks can end before they begin.
            let (first, last) = (first.min(last), first.max(last));
            plan.index.insert(task.id, plan.entries.len());
            plan.spans.push(Span { task: task.id, first, last, is_summary: entry.is_parent });
            plan.entries.push(entry);
        }
        plan.lanes = Lanes::new(&plan.spans);
        plan
    }

    /// Position of a task with dates.
    pub fn position(&self, task: TaskId) -> Option<usize> {
        self.index.get(&task).copied()
    }

    pub fn undated(&self, task: TaskId) -> Option<&Entry> {
        self.undated.iter().find(|entry| entry.task == task)
    }

    /// The tasks of one day, in the order of the bars.
    pub fn on(&self, day: Day) -> Vec<usize> {
        let segments = self.lanes.week(crate::layout::week_of(day)).iter();
        let here = segments.filter(|s| s.covers(crate::layout::column_of(day)));
        here.map(|s| s.span).collect()
    }
}

fn entry(task: &Task, is_parent: bool, cx: &query::Context) -> Entry {
    let status = cx.catalog.statuses.get(&task.status);
    let group = cx.catalog.status_group(task.status);
    let due = task.schedule.due();
    Entry {
        task: task.id,
        title: task.title.clone(),
        status: status.map_or_else(|| "Unknown status".into(), |s| s.name.clone()),
        color: status.map_or(Color::NEUTRAL, |s| s.color),
        schedule: task.schedule,
        people: task.assignees.clone(),
        is_parent,
        is_closed: matches!(group, StatusGroup::Completed | StatusGroup::Canceled),
        is_overdue: group == StatusGroup::Active && due.is_some_and(|due| due < cx.today),
        sync: task.sync,
    }
}

#[cfg(test)]
mod tests {
    #![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

    use demo::{Clock, DataSet, DemoBackend, Options, known::folders};
    use jiff::civil::Weekday;
    use model::{Backend, FolderId, Scope};

    use super::*;

    /// The tasks of a folder as the application gets them.
    #[expect(clippy::disallowed_methods, reason = "a test has no window that could freeze")]
    fn tasks(data: &DataSet, folder: FolderId) -> Vec<Task> {
        let backend = DemoBackend::with(data.clone(), Clock::fixed(), Options::default());
        let reply = backend.tasks(Scope::Folder(folder));
        gtk::glib::MainContext::new().block_on(reply).unwrap().tasks
    }

    fn plan(data: &DataSet, tasks: &[Task]) -> Plan {
        let now = Clock::fixed().now();
        let cx = query::Context {
            catalog: &data.catalog,
            today: now.date(),
            zone: now.time_zone(),
            first_weekday: Weekday::Sunday,
        };
        Plan::new(tasks, &ViewSettings::default(), Days::starting_on(Weekday::Sunday), &cx)
    }

    #[test]
    fn cap_calendar__month_has_every_open_task_with_dates() {
        let data = DataSet::new(&Clock::fixed());
        let tasks = tasks(&data, folders::HARBOR_DRONE);
        let plan = plan(&data, &tasks);
        let open = tasks.iter().filter(|task| {
            !matches!(
                data.catalog.status_group(task.status),
                StatusGroup::Completed | StatusGroup::Canceled
            )
        });
        let (mut dated, mut undated) = (0, 0);
        for task in open {
            let Some((first, last)) = task.schedule.span() else {
                assert!(plan.undated(task.id).is_some(), "{}", task.title);
                undated += 1;
                continue;
            };
            dated += 1;
            for day in plan.days.number(first)..=plan.days.number(last) {
                let here = plan.on(day);
                assert!(here.iter().any(|at| plan.entries[*at].task == task.id), "{}", task.title);
            }
        }
        assert!(dated > 10);
        assert_eq!((plan.entries.len(), plan.undated.len()), (dated, undated));
    }

    /// Run with `cargo test --release -p ui-calendar -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, only meaningful in a release build"]
    fn a_plan_of_five_thousand_tasks_is_fast() {
        let data = DataSet::with_generated(&Clock::fixed(), 5_000);
        let tasks = tasks(&data, folders::GENERATED);
        assert_eq!(tasks.len(), 5_000);
        let started = std::time::Instant::now();
        let rounds = 20;
        for _ in 0..rounds {
            assert!(!plan(&data, &tasks).entries.is_empty());
        }
        let took = started.elapsed() / rounds;
        println!("{took:?} to plan 5,000 tasks");
        assert!(took.as_millis() < 16, "{took:?}");
    }
}
