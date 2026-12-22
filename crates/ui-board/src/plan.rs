//! Which cards are in which column and lane. The rules themselves are in `model::query`.

use std::collections::{HashMap, HashSet};

use model::query::{self, Context, Key, Label};
use model::{FolderId, Property, Sort, Task, TaskId, ViewSettings, WorkflowId};

/// The board as it should look.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// What the columns stand for.
    pub by: Property,
    pub lanes_by: Option<Property>,
    /// Whether the user decides the order, rather than a sort key.
    pub manual: bool,
    /// Whether finished tasks are shown.
    pub completed: bool,
    /// The workflow the columns come from, when they are statuses.
    pub workflow: Option<WorkflowId>,
    pub columns: Vec<Column>,
    /// One without a label when there are no lanes.
    pub lanes: Vec<Lane>,
    /// Tasks on the board. One that is in several columns counts once.
    pub matches: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub label: Label,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub label: Option<Label>,
    pub count: usize,
    /// For every column, its cards from top to bottom as positions in the slice of tasks.
    pub cells: Vec<Vec<usize>>,
}

/// Arranges the tasks. `folder` decides the columns while there are no tasks to go by.
pub fn plan(
    tasks: &[Task],
    settings: &ViewSettings,
    lanes_by: Option<Property>,
    folder: Option<FolderId>,
    cx: &Context,
) -> Plan {
    let by = settings.group.unwrap_or(Property::Status);
    let lanes_by = lanes_by.filter(|lanes| *lanes != by);
    let known = |task: &Task| cx.catalog.statuses.contains_key(&task.status);
    let workflow = if tasks.iter().any(known) {
        None
    } else {
        folder.and_then(|folder| cx.catalog.workflow_of(folder))
    };
    let groups = query::board(tasks, settings, workflow, cx);
    let workflow = workflow.or_else(|| {
        // The workflow's own columns come first.
        let first = groups.first().map(|group| &group.label.key);
        let Some(Key::Status(id)) = first else { return None };
        cx.catalog.statuses.get(id).map(|status| status.workflow)
    });

    let mut seen = HashSet::new();
    let shown: Vec<usize> = groups
        .iter()
        .flat_map(|group| group.tasks.iter().copied())
        .filter(|task| seen.insert(*task))
        .collect();
    let columns = groups
        .iter()
        .map(|group| Column { label: group.label.clone(), count: group.tasks.len() })
        .collect();
    let lanes = match lanes_by {
        None => {
            let cells = groups.into_iter().map(|group| group.tasks).collect();
            vec![Lane { label: None, count: shown.len(), cells }]
        }
        Some(lanes_by) => {
            let mut lanes: Vec<Lane> = query::group(tasks, &shown, lanes_by, cx)
                .into_iter()
                .map(|lane| Lane {
                    label: Some(lane.label),
                    count: lane.tasks.len(),
                    cells: vec![Vec::new(); groups.len()],
                })
                .collect();
            let places: HashMap<Key, usize> = lanes
                .iter()
                .enumerate()
                .filter_map(|(at, lane)| Some((lane.label.as_ref()?.key.clone(), at)))
                .collect();
            for (column, group) in groups.iter().enumerate() {
                for part in query::group(tasks, &group.tasks, lanes_by, cx) {
                    if let Some(lane) = places.get(&part.label.key) {
                        lanes[*lane].cells[column] = part.tasks;
                    }
                }
            }
            lanes
        }
    };
    let manual = settings.sort == Sort::Manual;
    let completed = settings.show_completed;
    Plan { by, lanes_by, manual, completed, workflow, columns, lanes, matches: shown.len() }
}

/// For every task with subtasks: how many are done, and how many there are.
pub fn subtasks(tasks: &[Task], cx: &Context) -> HashMap<TaskId, (usize, usize)> {
    let mut counts: HashMap<TaskId, (usize, usize)> = HashMap::new();
    for task in tasks {
        let group = cx.catalog.status_group(task.status);
        if group == model::StatusGroup::Canceled {
            continue;
        }
        for parent in &task.parents {
            let count = counts.entry(*parent).or_default();
            count.0 += usize::from(group == model::StatusGroup::Completed);
            count.1 += 1;
        }
    }
    counts
}

/// Where dragged cards go in the shared order: next to the nearest card that stays.
///
/// `cards` are those of the cell in order, and `index` is the gap the user pointed at. `None` if
/// the order does not change, or if there is nothing to be next to.
pub fn anchor(cards: &[TaskId], index: usize, moving: &[TaskId]) -> Option<(TaskId, model::Side)> {
    let after = arranged(cards, index, moving);
    // The result would be the same list.
    if after == cards {
        return None;
    }
    let first = after.iter().position(|id| Some(id) == moving.first())?;
    let above = first.checked_sub(1).and_then(|at| after.get(at));
    let below = after.get(first + moving.len());
    match (above, below) {
        (Some(above), _) => Some((*above, model::Side::Below)),
        (None, Some(below)) => Some((*below, model::Side::Above)),
        (None, None) => None,
    }
}

/// The cards of a cell after `moving` were put into the gap `index`.
pub fn arranged(cards: &[TaskId], index: usize, moving: &[TaskId]) -> Vec<TaskId> {
    let (before, after) = cards.split_at(index.min(cards.len()));
    let on_the_move: HashSet<TaskId> = moving.iter().copied().collect();
    let stays = |id: &&TaskId| !on_the_move.contains(id);
    let before = before.iter().filter(stays);
    before.chain(moving).chain(after.iter().filter(stays)).copied().collect()
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use demo::known::{folders, statuses, tasks};
    use demo::{Clock, DataSet, DemoBackend};
    use gtk::glib;
    use jiff::civil::Weekday;
    use jiff::tz::TimeZone;
    use model::{Backend, Scope, Side};

    use super::*;

    #[expect(clippy::disallowed_methods, reason = "a test has no window that could freeze")]
    fn arrange(folder: FolderId, settings: &ViewSettings, lanes: Option<Property>) -> Shown {
        let clock = Clock::fixed();
        let data = DataSet::new(&clock);
        let backend = DemoBackend::new();
        let set = glib::MainContext::new().block_on(backend.tasks(Scope::Folder(folder)));
        let tasks = set.expect("a known folder").tasks;
        let today = clock.now().date();
        let cx = Context {
            catalog: &data.catalog,
            today,
            zone: &TimeZone::UTC,
            first_weekday: Weekday::Sunday,
        };
        let plan = plan(&tasks, settings, lanes, Some(folder), &cx);
        Shown { plan, tasks }
    }

    struct Shown {
        plan: Plan,
        tasks: Vec<Task>,
    }

    impl Shown {
        fn columns(&self) -> Vec<(&str, usize)> {
            self.plan.columns.iter().map(|c| (c.label.title.as_str(), c.count)).collect()
        }
    }

    #[test]
    fn cap_board__columns_follow_the_workflow_with_counts() {
        let shown = arrange(folders::HARBOR_DRONE, &ViewSettings::default(), None);
        let titles: Vec<_> = shown.columns().into_iter().map(|(title, _)| title).collect();
        assert_eq!(
            titles,
            [
                "Backlog",
                "Ready",
                "In Progress",
                "In Review",
                "Blocked",
                "Done",
                "On Hold",
                "Canceled"
            ]
        );
        for (at, (title, count)) in shown.columns().into_iter().enumerate() {
            assert_eq!(count, shown.plan.lanes[0].cells[at].len(), "{title}");
        }
        assert_eq!(shown.plan.workflow, Some(statuses::ENGINEERING));
    }

    #[test]
    fn an_empty_folder_shows_the_columns_of_its_workflow() {
        let shown = arrange(folders::EMPTY, &ViewSettings::default(), None);
        assert!(shown.tasks.is_empty());
        assert_eq!(shown.columns().first(), Some(&("Backlog", 0)));
    }

    #[test]
    fn cap_board__foreign_status_has_a_column_of_its_own() {
        let clock = Clock::fixed();
        let data = DataSet::new(&clock);
        let all: Vec<Task> = data.records.iter().map(|record| record.task.clone()).collect();
        let stray = [tasks::FOREIGN_STATUS, tasks::UNKNOWN_STATUS, tasks::HIDDEN_STATUS];
        let keep = |task: &&Task| {
            stray.contains(&task.id) || task.folders.contains(&folders::HARBOR_DRONE)
        };
        let some: Vec<Task> = all.iter().filter(keep).cloned().collect();
        let today = clock.now().date();
        let cx = Context {
            catalog: &data.catalog,
            today,
            zone: &TimeZone::UTC,
            first_weekday: Weekday::Sunday,
        };
        let settings = ViewSettings { show_completed: true, ..ViewSettings::default() };
        let plan = plan(&some, &settings, None, None, &cx);
        for id in stray {
            let status = data.record(id).map(|record| record.task.status).expect("a known task");
            let column = plan.columns.iter().position(|c| c.label.key == Key::Status(status));
            let column = column.expect("a column of its own");
            assert!(plan.lanes[0].cells[column].iter().any(|at| some[*at].id == id), "{id:?}");
        }
    }

    #[test]
    fn lanes_divide_every_column_without_losing_a_card() {
        let settings = ViewSettings::default();
        let plain = arrange(folders::HARBOR_DRONE, &settings, None);
        let lanes = arrange(folders::HARBOR_DRONE, &settings, Some(Property::Assignees));
        assert_eq!(plain.columns(), lanes.columns());
        assert!(lanes.plan.lanes.len() > 3);
        for column in 0..plain.plan.columns.len() {
            let mut together: Vec<usize> =
                lanes.plan.lanes.iter().flat_map(|lane| lane.cells[column].clone()).collect();
            let mut all = plain.plan.lanes[0].cells[column].clone();
            together.sort_unstable();
            all.sort_unstable();
            assert_eq!(together, all);
        }
        // Lanes of what the columns already show would all be the same.
        let same = arrange(folders::HARBOR_DRONE, &settings, Some(Property::Status));
        assert_eq!(same.plan.lanes_by, None);
    }

    #[test]
    fn a_drop_is_placed_next_to_a_card_that_stays() {
        let [a, b, c, d] = [1, 2, 3, 4].map(TaskId);
        let cards = [a, b, c, d];
        assert_eq!(anchor(&cards, 2, &[d]), Some((b, Side::Below)));
        assert_eq!(anchor(&cards, 0, &[c]), Some((a, Side::Above)));
        // Between two that move as well: the nearest that stays.
        assert_eq!(anchor(&cards, 2, &[b, c]), None);
        assert_eq!(anchor(&cards, 4, &[a, b]), Some((d, Side::Below)));
        // Back where it was.
        assert_eq!(anchor(&cards, 1, &[b]), None);
        assert_eq!(anchor(&cards, 2, &[b]), None);
        assert_eq!(anchor(&[], 0, &[a]), None);
        assert_eq!(anchor(&[b], 1, &[a]), Some((b, Side::Below)));
    }
}
