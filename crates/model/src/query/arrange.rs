use std::collections::HashMap;
use std::ops::Range;

use super::group::label;
use super::sort::options_of;
use super::{Context, Group, Key, Label, Matcher, When, group, sort};
use crate::id_map::IdMap;
use crate::{
    Filter, Property, Sort, StatusGroup, StatusId, Task, TaskId, ViewSettings, WorkflowId,
};

/// The rows of a table or Gantt chart: every task directly followed by its subtasks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub rows: Vec<Row>,
    /// Consecutive parts of `rows`. Empty if the view is not grouped.
    pub sections: Vec<Section>,
    /// How many tasks match the filter. A task that is in several places counts once.
    pub matches: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// Position in the slice of tasks. A task with several parents has several rows.
    pub task: usize,
    /// 0 for a top-level row.
    pub depth: usize,
    /// The first row after this one that is not below it. If that is the next row, the task has
    /// nothing to expand.
    pub end: usize,
    /// Does not match the filter; shown only because something below it does.
    pub context: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub label: Label,
    pub rows: Range<usize>,
    /// Top-level tasks. Subtasks do not count, as in Wrike.
    pub count: usize,
}

impl Table {
    pub fn has_children(&self, row: usize) -> bool {
        self.rows.get(row).is_some_and(|r| r.end > row + 1)
    }

    /// The rows of a range that are not inside a collapsed row. The range must start at a
    /// top-level row, such as a section or everything.
    pub fn visible(&self, range: Range<usize>, is_open: impl Fn(&Row) -> bool) -> Vec<usize> {
        let mut visible = Vec::new();
        let mut at = range.start;
        while at < range.end.min(self.rows.len()) {
            visible.push(at);
            let row = &self.rows[at];
            at = if is_open(row) { at + 1 } else { row.end };
        }
        visible
    }
}

/// Filters, sorts, groups and nests tasks.
///
/// - Parents of a match stay, marked as context. Subtasks that do not match are hidden.
/// - A subtask is listed under its parents only, unless none of them is in `tasks`.
/// - Groups divide the top-level tasks; subtasks stay with their parent.
pub fn table(tasks: &[Task], settings: &ViewSettings, cx: &Context) -> Table {
    let matches = matching(tasks, settings, cx);
    let count = matches.iter().filter(|m| **m).count();
    let tree = Tree::new(tasks, matches, settings, cx);

    let mut table = Table { matches: count, ..Table::default() };
    let mut writer =
        Writer { tree: &tree, on_path: vec![false; tasks.len()], seen: vec![false; tasks.len()] };
    let Some(property) = settings.group else {
        writer.write(&tree.roots, &mut table.rows);
        return table;
    };
    for group in ordered_groups(tasks, &tree.roots, property, settings.sort, cx) {
        let start = table.rows.len();
        writer.write(&group.tasks, &mut table.rows);
        table.sections.push(Section {
            label: group.label,
            rows: start..table.rows.len(),
            count: group.tasks.len(),
        });
    }
    table
}

/// Columns of cards: by status, or by the property the view is grouped by.
///
/// Statuses of the workflow come first, in its order, also when they are empty, so that a card
/// can be dropped there. Hidden statuses and those of other workflows get a column when a task
/// has them. Without a `workflow` it is the one most tasks use. For a field with options, every
/// option has a column. Subtasks are cards like any other.
pub fn board(
    tasks: &[Task],
    settings: &ViewSettings,
    workflow: Option<WorkflowId>,
    cx: &Context,
) -> Vec<Group> {
    let matches = matching(tasks, settings, cx);
    let mut indices: Vec<usize> = (0..tasks.len()).filter(|&i| matches[i]).collect();
    sort(tasks, &mut indices, settings.sort, cx);

    let property = settings.group.unwrap_or(Property::Status);
    let mut groups = group(tasks, &indices, property, cx);
    let columns: Vec<Key> = match property {
        Property::Status => workflow
            .or_else(|| usual_workflow(tasks, cx))
            .and_then(|id| cx.catalog.workflows.get(&id))
            .map(|w| visible_statuses(&w.statuses, &groups, cx))
            .unwrap_or_default(),
        Property::Field(id) => options_of(cx.catalog.fields.get(&id))
            .iter()
            .map(|option| Key::Text(option.value.clone()))
            .collect(),
        _ => Vec::new(),
    };
    let mut board: Vec<Group> = Vec::with_capacity(columns.len() + groups.len());
    for key in columns {
        board.push(match groups.iter().position(|g| g.label.key == key) {
            Some(place) => groups.remove(place),
            None => Group { label: label(key, property, cx), tasks: Vec::new() },
        });
    }
    board.append(&mut groups);
    board
}

/// The user's active tasks: overdue, today, this week, later and without a date, in that order.
/// All five groups are always there, so an empty one can be shown or left out.
pub fn my_work(tasks: &[Task], filter: &Filter, cx: &Context) -> Vec<Group> {
    let mut matcher = Matcher::new(filter, cx);
    let mut indices: Vec<usize> = (0..tasks.len())
        .filter(|&i| {
            let task = &tasks[i];
            cx.catalog.me.is_some_and(|me| task.assignees.contains(&me))
                && cx.catalog.status_group(task.status) == StatusGroup::Active
                && matcher.matches(task)
        })
        .collect();
    sort(tasks, &mut indices, Sort::By { property: Property::Due, descending: false }, cx);

    let whens = [When::Overdue, When::Today, When::ThisWeek, When::Later];
    let keys = whens.into_iter().map(Key::When).chain([Key::Empty]);
    let mut groups: Vec<Group> =
        keys.map(|key| Group { label: label(key, Property::Due, cx), tasks: Vec::new() }).collect();
    for index in indices {
        let key = When::of(&tasks[index], cx).map_or(Key::Empty, Key::When);
        if let Some(group) = groups.iter_mut().find(|g| g.label.key == key) {
            group.tasks.push(index);
        }
    }
    groups
}

fn matching(tasks: &[Task], settings: &ViewSettings, cx: &Context) -> Vec<bool> {
    let mut matcher = Matcher::new(&settings.filter, cx);
    let shown = |task: &Task| {
        settings.show_completed
            || !matches!(
                cx.catalog.status_group(task.status),
                StatusGroup::Completed | StatusGroup::Cancelled
            )
    };
    tasks.iter().map(|task| shown(task) && matcher.matches(task)).collect()
}

/// Groups follow the sort direction if the view is sorted by the same property.
fn ordered_groups(
    tasks: &[Task],
    indices: &[usize],
    by: Property,
    sort: Sort,
    cx: &Context,
) -> Vec<Group> {
    let mut groups = group(tasks, indices, by, cx);
    if matches!(sort, Sort::By { property, descending: true } if property == by) {
        let empty = groups.iter().position(|g| g.label.key == Key::Empty).unwrap_or(groups.len());
        groups[..empty].reverse();
    }
    groups
}

fn usual_workflow(tasks: &[Task], cx: &Context) -> Option<WorkflowId> {
    let mut counts: HashMap<WorkflowId, usize> = HashMap::new();
    for status in tasks.iter().filter_map(|task| cx.catalog.statuses.get(&task.status)) {
        *counts.entry(status.workflow).or_default() += 1;
    }
    counts.into_iter().max_by_key(|&(id, count)| (count, std::cmp::Reverse(id))).map(|(id, _)| id)
}

fn visible_statuses(statuses: &[StatusId], groups: &[Group], cx: &Context) -> Vec<Key> {
    let used = |id: StatusId| groups.iter().any(|g| g.label.key == Key::Status(id));
    let hidden = |id: StatusId| cx.catalog.statuses.get(&id).is_none_or(|s| s.hidden);
    statuses.iter().filter(|id| !hidden(**id) || used(**id)).map(|id| Key::Status(*id)).collect()
}

/// The shown tasks and how they are nested. Everything is in display order.
#[derive(Debug)]
struct Tree {
    matches: Vec<bool>,
    children: Vec<Vec<usize>>,
    roots: Vec<usize>,
}

impl Tree {
    fn new(tasks: &[Task], matches: Vec<bool>, settings: &ViewSettings, cx: &Context) -> Self {
        let places: IdMap<TaskId, usize> =
            tasks.iter().enumerate().map(|(i, task)| (task.id, i)).collect();
        let parents_of = |i: usize| {
            tasks[i]
                .parents
                .iter()
                .filter_map(|id| places.get(id).copied())
                .filter(move |p| *p != i)
        };

        let mut shown = matches.clone();
        let mut open: Vec<usize> = (0..tasks.len()).filter(|&i| shown[i]).collect();
        while let Some(i) = open.pop() {
            for parent in parents_of(i) {
                if !std::mem::replace(&mut shown[parent], true) {
                    open.push(parent);
                }
            }
        }

        let mut order: Vec<usize> = (0..tasks.len()).filter(|&i| shown[i]).collect();
        sort(tasks, &mut order, settings.sort, cx);

        let mut children = vec![Vec::new(); tasks.len()];
        let mut is_root = vec![false; tasks.len()];
        for &i in &order {
            is_root[i] = true;
            for parent in parents_of(i) {
                is_root[i] = false;
                if children[parent].last() != Some(&i) {
                    children[parent].push(i);
                }
            }
        }

        // Tasks that are each other's parents have no root. Make the first one a root, or none
        // of them would be shown.
        let mut reached = vec![false; tasks.len()];
        let reach = |from: usize, reached: &mut Vec<bool>| {
            let mut open = vec![from];
            while let Some(i) = open.pop() {
                if !std::mem::replace(&mut reached[i], true) {
                    open.extend(&children[i]);
                }
            }
        };
        for &i in order.iter().filter(|&&i| is_root[i]) {
            reach(i, &mut reached);
        }
        for &i in &order {
            if !reached[i] {
                is_root[i] = true;
                reach(i, &mut reached);
            }
        }

        order.retain(|&i| is_root[i]);
        Self { matches, children, roots: order }
    }
}

/// Turns the tree into rows.
struct Writer<'a> {
    tree: &'a Tree,
    /// Tasks between the current row and its top-level row, so that a cycle is not followed.
    on_path: Vec<bool>,
    seen: Vec<bool>,
}

impl Writer<'_> {
    /// Tasks with several parents can multiply. Beyond this many rows, one that was already
    /// written is repeated without its subtasks.
    const MANY_ROWS: usize = 200_000;

    fn write(&mut self, roots: &[usize], rows: &mut Vec<Row>) {
        // Not recursive, because nothing limits how deep subtasks go. Each entry is a row that
        // is still open and the number of its children that are done.
        let mut open: Vec<(usize, usize)> = Vec::new();
        for &root in roots {
            self.push(root, &mut open, rows);
            while let Some((row, done)) = open.last_mut() {
                let task = rows[*row].task;
                if let Some(&child) = self.tree.children[task].get(*done) {
                    *done += 1;
                    if !self.on_path[child] {
                        self.push(child, &mut open, rows);
                    }
                    continue;
                }
                rows[*row].end = rows.len();
                self.on_path[task] = false;
                open.pop();
            }
        }
    }

    fn push(&mut self, task: usize, open: &mut Vec<(usize, usize)>, rows: &mut Vec<Row>) {
        let context = !self.tree.matches[task];
        rows.push(Row { task, depth: open.len(), end: rows.len() + 1, context });
        if !std::mem::replace(&mut self.seen[task], true) || rows.len() < Self::MANY_ROWS {
            self.on_path[task] = true;
            open.push((rows.len() - 1, 0));
        }
    }
}
