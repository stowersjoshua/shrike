//! The list of rows: folders, tasks and subtasks as a flattened tree.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;

use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use model::query::{self, Matcher};
use model::{
    Filter, FolderId, FolderKind, Link, LinkId, LinkKind, Schedule, Scope, StatusGroup, TaskId,
    ViewSettings,
};

use crate::graph::Lists;
use crate::moves::contradicts;
use crate::work::WorkLine;
use crate::{Days, Plan, day_number};

/// Stops runaway lists when tasks with several parents are nested in each other.
const MAX_ROWS: usize = 100_000;

/// Names one place in the tree. The same task under two parents has two row ids. Stable across
/// updates and restarts, so it can be used to remember what is collapsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowId(pub u64);

/// Rows that are open or closed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folds {
    pub all_collapsed: bool,
    /// Rows that differ from `all_collapsed`, in the list right now or not.
    pub except: BTreeSet<RowId>,
}

impl Folds {
    fn is_collapsed(&self, id: RowId) -> bool {
        self.except.contains(&id) != self.all_collapsed
    }

    fn set(&mut self, id: RowId, collapsed: bool) {
        if collapsed == self.all_collapsed {
            self.except.remove(&id);
        } else {
            self.except.insert(id);
        }
    }
}

/// Which rows are collapsed, for a copy that is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Collapsed {
    /// Without a filter.
    pub usual: Folds,
    /// What was closed while this filter was on. `None` if there is none or everything is open.
    pub filtered: Option<(Filter, Folds)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Folder(FolderId),
    Task(TaskId),
}

/// What a row shows on the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Bar(Days),
    Milestone(i32),
    /// A folder or project: from its first to its last task, or its own dates if it has no tasks.
    Summary(Days),
}

impl Span {
    pub fn of(schedule: &Schedule) -> Option<Self> {
        match schedule {
            Schedule::Backlog { .. } => None,
            Schedule::Milestone { due } => Some(Self::Milestone(day_number(due.date()))),
            Schedule::Planned { .. } => Days::of(schedule).map(Self::Bar),
        }
    }

    pub fn days(self) -> Days {
        match self {
            Self::Bar(days) | Self::Summary(days) => days,
            Self::Milestone(day) => Days { start: day, end: day + 1 },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub id: RowId,
    pub item: Item,
    pub depth: u16,
    /// Has rows below it that can be hidden.
    pub expandable: bool,
    pub collapsed: bool,
    /// Does not match the filter; shown only because something below it does.
    pub context: bool,
    /// `None` for unscheduled tasks: they have a row but no bar.
    pub span: Option<Span>,
    /// From the first to the last task below this one, filtered or collapsed ones included.
    pub inner: Option<Days>,
    /// A project's own start and end (exclusive), to be marked on its bar.
    pub project: (Option<i32>, Option<i32>),
}

impl Row {
    pub fn task(&self) -> Option<TaskId> {
        match self.item {
            Item::Task(id) => Some(id),
            Item::Folder(_) => None,
        }
    }
}

/// A link between two rows. A task with several rows can have several lines for one link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    pub link: LinkId,
    pub kind: LinkKind,
    pub from: u32,
    pub to: u32,
    /// The dates of two active tasks contradict the link.
    pub conflict: bool,
}

/// What to list and how.
#[derive(Clone, Copy, Debug)]
pub struct RowQuery<'a> {
    pub scope: Scope,
    /// Uses the filter, the order and whether completed tasks are shown.
    pub settings: &'a ViewSettings,
    pub today: Date,
    /// Decides on which day something was created, updated or completed.
    pub zone: &'a TimeZone,
    /// Where "this week" begins in the filter.
    pub first_weekday: Weekday,
}

/// The part of the list that changed: `removed` rows at `at` were replaced by `inserted` new ones.
/// Rows outside of it kept their place, though their dates may differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Splice {
    pub at: usize,
    pub removed: usize,
    pub inserted: usize,
}

impl Splice {
    pub fn is_empty(&self) -> bool {
        self.removed == 0 && self.inserted == 0
    }
}

#[derive(Clone, Debug, Default)]
pub struct Rows {
    rows: Vec<Row>,
    lines: Vec<Line>,
    /// Rows by task, sorted.
    places: Vec<(TaskId, u32)>,
    truncated: bool,
    /// What the user collapsed without a filter.
    usual: Folds,
    /// The filter that is on, and what was collapsed since. A filter opens every row that holds a
    /// match, or the matches could not be seen. The usual ones are as before once it is off.
    filtered: Option<(Filter, Folds)>,
    /// Waits for the list to be filtered like this.
    restored: Option<(Filter, Folds)>,
}

impl Rows {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn as_slice(&self) -> &[Row] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn get(&self, row: usize) -> Option<&Row> {
        self.rows.get(row)
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// True if the list was cut off because broken data nests tasks endlessly.
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Every row that shows `task`, from top to bottom.
    pub fn rows_of(&self, task: TaskId) -> impl Iterator<Item = usize> {
        let from = self.places.partition_point(|p| p.0 < task);
        self.places[from..].iter().take_while(move |p| p.0 == task).map(|p| p.1 as usize)
    }

    pub fn position(&self, id: RowId) -> Option<usize> {
        self.rows.iter().position(|r| r.id == id)
    }

    /// From the first to the last scheduled day, for "fit". `None` if nothing is scheduled.
    pub fn days(&self) -> Option<Days> {
        self.rows.iter().filter_map(|r| r.span).map(Span::days).reduce(Days::union)
    }

    pub fn is_collapsed(&self, id: RowId) -> bool {
        self.folds().is_collapsed(id)
    }

    fn folds(&self) -> &Folds {
        self.filtered.as_ref().map_or(&self.usual, |(_, folds)| folds)
    }

    fn folds_mut(&mut self) -> &mut Folds {
        self.filtered.as_mut().map_or(&mut self.usual, |(_, folds)| folds)
    }

    /// Takes effect with the next [`Self::refresh`], like collapsing or expanding everything.
    pub fn set_collapsed(&mut self, id: RowId, collapsed: bool) {
        self.folds_mut().set(id, collapsed);
    }

    pub fn collapse_all(&mut self) {
        *self.folds_mut() = Folds { all_collapsed: true, except: BTreeSet::new() };
    }

    pub fn expand_all(&mut self) {
        *self.folds_mut() = Folds::default();
    }

    pub fn collapsed(&self) -> Collapsed {
        let filtered = self.restored.as_ref().or(self.filtered.as_ref());
        let filtered = filtered.filter(|(_, folds)| *folds != Folds::default()).cloned();
        Collapsed { usual: self.usual.clone(), filtered }
    }

    /// Takes effect with the next [`Self::refresh`] too. The filter may follow a little later.
    pub fn restore_collapsed(&mut self, collapsed: Collapsed) {
        self.usual = collapsed.usual;
        self.restored = collapsed.filtered;
        // The same filter can stay on, and then it has to begin again.
        self.filtered = None;
    }

    fn follow_filter(&mut self, filter: &Filter) {
        if self.restored.as_ref().is_some_and(|(of, _)| of == filter) {
            self.filtered = self.restored.take();
        } else if !filter.is_active() {
            self.filtered = None;
        } else if self.filtered.as_ref().is_none_or(|(of, _)| of != filter) {
            self.filtered = Some((filter.clone(), Folds::default()));
        }
    }

    /// Lists the plan again after it, the query or a collapsed row changed.
    pub fn refresh(&mut self, plan: &Plan, query: &RowQuery<'_>) -> Splice {
        self.follow_filter(&query.settings.filter);
        let tree = Tree::new(plan, query);
        let old = std::mem::take(&mut self.rows);
        self.rows = self.flatten(plan, &tree);

        self.places.clear();
        let place = |(at, row): (usize, &Row)| row.task().map(|id| (id, at as u32));
        self.places.extend(self.rows.iter().enumerate().filter_map(place));
        self.places.sort_unstable();
        self.lines = self.connect(plan);

        let same = |(a, b): &(&Row, &Row)| a.id == b.id;
        let at = old.iter().zip(&self.rows).take_while(same).count();
        let tail = old[at..].iter().rev().zip(self.rows[at..].iter().rev());
        let kept = tail.take_while(same).count();
        Splice { at, removed: old.len() - at - kept, inserted: self.rows.len() - at - kept }
    }

    fn flatten(&mut self, plan: &Plan, tree: &Tree) -> Vec<Row> {
        let mut rows = Vec::with_capacity(tree.nodes.len());
        let mut on_path = vec![false; tree.nodes.len()];
        // The open nodes from the top down to the current one, each with its next child.
        let mut path = vec![(tree.root, 0usize, RowId(0))];
        on_path[tree.root as usize] = true;
        self.truncated = false;
        while let Some((parent, next, parent_id)) = path.last_mut() {
            let Some(&child) = tree.children.of(*parent).get(*next) else {
                on_path[*parent as usize] = false;
                path.pop();
                continue;
            };
            *next += 1;
            let node = &tree.nodes[child as usize];
            if !node.shown || on_path[child as usize] {
                continue;
            }
            if rows.len() == MAX_ROWS {
                self.truncated = true;
                break;
            }
            let id = child_id(*parent_id, node.item);
            let below = tree.children.of(child);
            let expandable =
                below.iter().any(|&c| tree.nodes[c as usize].shown && !on_path[c as usize]);
            let collapsed = expandable && self.is_collapsed(id);
            let project = tree.project_dates(plan, node.item);
            let span = match node.item {
                Item::Task(_) => node.own,
                Item::Folder(_) => node.inner.or_else(|| own_days(project)).map(Span::Summary),
            };
            rows.push(Row {
                id,
                item: node.item,
                depth: (path.len() - 1).min(usize::from(u16::MAX)) as u16,
                expandable,
                collapsed,
                context: !node.matches && matches!(node.item, Item::Task(_)),
                span,
                inner: node.inner,
                project,
            });
            if expandable && !collapsed {
                on_path[child as usize] = true;
                path.push((child, 0, id));
            }
        }
        rows
    }

    /// Finds the rows each link runs between. With several rows per task, every row gets a line to
    /// the nearest row at the other end.
    fn connect(&self, plan: &Plan) -> Vec<Line> {
        let line = WorkLine::new(plan);
        let mut lines = Vec::with_capacity(plan.links().len());
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (link, ends) in plan.links().iter().zip(&plan.graph.ends) {
            let Some((pred, succ)) = *ends else { continue };
            let from = self.places_of(link.predecessor);
            let to = self.places_of(link.successor);
            if from.is_empty() || to.is_empty() {
                continue;
            }
            pairs.clear();
            pairs.extend(from.iter().map(|f| (f.1, nearest(f.1, to))));
            pairs.extend(to.iter().map(|t| (nearest(t.1, from), t.1)));
            pairs.sort_unstable();
            pairs.dedup();
            let ends = [pred, succ].map(|at| (at, &plan.at(at).schedule));
            let conflict = contradicts(plan, &line, link, ends);
            let Link { id, kind, .. } = *link;
            lines.extend(pairs.iter().map(|&(from, to)| Line {
                link: id,
                kind,
                from,
                to,
                conflict,
            }));
        }
        lines
    }

    fn places_of(&self, task: TaskId) -> &[(TaskId, u32)] {
        let from = self.places.partition_point(|p| p.0 < task);
        let count = self.places[from..].iter().take_while(|p| p.0 == task).count();
        &self.places[from..from + count]
    }

    /// The rows that touch a strip of the list, in pixels from its top.
    pub fn in_view(&self, top: f64, height: f64, row_height: f64) -> Range<usize> {
        let row = |y: f64| (y.max(0.0) as usize).min(self.rows.len());
        row((top / row_height).floor())..row(((top + height) / row_height).ceil())
    }
}

fn nearest(row: u32, places: &[(TaskId, u32)]) -> u32 {
    places.iter().map(|p| p.1).min_by_key(|p| p.abs_diff(row)).unwrap_or(row)
}

fn own_days(project: (Option<i32>, Option<i32>)) -> Option<Days> {
    let (start, end) = (project.0?, project.1?);
    Some(Days { start, end: end.max(start + 1) })
}

/// Mixes the parent's id with the child, so that equal places get equal ids.
fn child_id(parent: RowId, item: Item) -> RowId {
    let (tag, id) = match item {
        Item::Folder(id) => (0x9e37_79b9_7f4a_7c15_u64, id.0),
        Item::Task(id) => (0xc2b2_ae3d_27d4_eb4f, id.0),
    };
    let mut hash = parent.0.rotate_left(23) ^ (id as u64).wrapping_mul(tag).wrapping_add(tag);
    hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    RowId(hash ^ (hash >> 31))
}

struct Node {
    item: Item,
    own: Option<Span>,
    inner: Option<Days>,
    matches: bool,
    shown: bool,
}

/// Tasks first (at their position in the plan), then folders. The scope's folder is the root; a
/// scope without a folder gets a made-up one.
struct Tree {
    nodes: Vec<Node>,
    children: Lists,
    root: u32,
}

impl Tree {
    fn new(plan: &Plan, query: &RowQuery<'_>) -> Self {
        let tasks = plan.tasks();
        let context = query::Context {
            catalog: plan.catalog(),
            today: query.today,
            zone: query.zone,
            first_weekday: query.first_weekday,
        };
        let mut matcher = Matcher::new(&query.settings.filter, &context);
        let mut nodes: Vec<Node> = tasks
            .iter()
            .map(|task| {
                let finished =
                    matches!(plan.group(task), StatusGroup::Completed | StatusGroup::Canceled);
                let matches = (query.settings.show_completed || !finished) && matcher.matches(task);
                let own = Span::of(&task.schedule);
                Node { item: Item::Task(task.id), own, inner: None, matches, shown: matches }
            })
            .collect();

        let root = nodes.len() as u32;
        let mut edges: Vec<(u32, u32)> = Vec::with_capacity(tasks.len() * 2);
        let folders = add_folders(plan, query, &mut nodes, &mut edges);

        let mut sorted: Vec<usize> = (0..tasks.len()).collect();
        query::sort(tasks, &mut sorted, query.settings.sort, &context);
        let sorted: Vec<u32> = sorted.into_iter().map(|at| at as u32).collect();
        let mut places: Vec<u32> = Vec::new();
        for &at in &sorted {
            let task = plan.at(at);
            places.clear();
            places.extend(task.parents.iter().filter_map(|p| plan.position(*p)));
            let above = places.len();
            for folder in &task.folders {
                // Listing it beside its own parent would show it twice in one folder.
                let beside = places[..above].iter().any(|&p| plan.at(p).folders.contains(folder));
                places.extend(folders.get(folder).filter(|_| !beside));
            }
            places.sort_unstable();
            places.dedup();
            places.retain(|&p| p != at);
            if places.is_empty() {
                places.push(root);
            }
            edges.extend(places.iter().map(|&parent| (parent, at)));
        }
        let mut children = Lists::new(nodes.len(), edges.iter().copied());
        if add_unreachable(&children, nodes.len(), root, &sorted, &mut edges) {
            children = Lists::new(nodes.len(), edges.iter().copied());
        }
        let parents = Lists::new(nodes.len(), edges.iter().map(|&(parent, child)| (child, parent)));
        let mut tree = Self { nodes, children, root };
        tree.show_ancestors(&parents);
        tree.widen_ancestors(&parents);
        tree
    }

    /// Everything above a shown node is shown too.
    fn show_ancestors(&mut self, parents: &Lists) {
        let shown = |(at, node): (usize, &Node)| node.shown.then_some(at as u32);
        let mut todo: Vec<u32> = self.nodes.iter().enumerate().filter_map(shown).collect();
        while let Some(at) = todo.pop() {
            for &parent in parents.of(at) {
                if !std::mem::replace(&mut self.nodes[parent as usize].shown, true) {
                    todo.push(parent);
                }
            }
        }
    }

    /// Works out `inner` for every node. Repeats a node only if its days grew, so circles end.
    fn widen_ancestors(&mut self, parents: &Lists) {
        let count = self.nodes.len();
        let mut queued = vec![true; count];
        let mut todo: VecDeque<u32> = (0..count as u32).collect();
        while let Some(at) = todo.pop_front() {
            queued[at as usize] = false;
            let node = &self.nodes[at as usize];
            let own = node.own.map(Span::days);
            let Some(days) = own.into_iter().chain(node.inner).reduce(Days::union) else {
                continue;
            };
            for &parent in parents.of(at) {
                let above = &mut self.nodes[parent as usize];
                let wider = above.inner.map_or(days, |inner| inner.union(days));
                if above.inner != Some(wider) {
                    above.inner = Some(wider);
                    if !std::mem::replace(&mut queued[parent as usize], true) {
                        todo.push_back(parent);
                    }
                }
            }
        }
    }

    fn project_dates(&self, plan: &Plan, item: Item) -> (Option<i32>, Option<i32>) {
        let Item::Folder(id) = item else { return (None, None) };
        match plan.catalog().folders.get(&id).map(|f| &f.kind) {
            Some(FolderKind::Project { start, end, .. }) => {
                (start.map(day_number), end.map(|d| day_number(d) + 1))
            }
            _ => (None, None),
        }
    }
}

/// Adds the root and all folders below it. Returns where each folder went.
fn add_folders(
    plan: &Plan,
    query: &RowQuery<'_>,
    nodes: &mut Vec<Node>,
    edges: &mut Vec<(u32, u32)>,
) -> HashMap<FolderId, u32> {
    let node =
        |id, shown| Node { item: Item::Folder(id), own: None, inner: None, matches: false, shown };
    let mut found = HashMap::new();
    let Scope::Folder(scope) = query.scope else {
        nodes.push(node(FolderId(0), true));
        return found;
    };
    let folders = &plan.catalog().folders;
    found.insert(scope, nodes.len() as u32);
    nodes.push(node(scope, true));
    let mut todo = VecDeque::from([scope]);
    while let Some(id) = todo.pop_front() {
        let parent = found[&id];
        let mut seen = HashSet::new();
        for child in folders.get(&id).map_or(&[][..], |f| &f.children) {
            let Some(folder) = folders.get(child).filter(|_| seen.insert(*child)) else { continue };
            let at = *found.entry(*child).or_insert_with(|| {
                let project = matches!(folder.kind, FolderKind::Project { .. });
                nodes.push(node(*child, project && query.settings.filter == Filter::default()));
                todo.push_back(*child);
                nodes.len() as u32 - 1
            });
            if at != parent {
                edges.push((parent, at));
            }
        }
    }
    found
}

/// Tasks that are only below each other would never be listed. Puts one of each circle at the top.
fn add_unreachable(
    children: &Lists,
    nodes: usize,
    root: u32,
    sorted: &[u32],
    edges: &mut Vec<(u32, u32)>,
) -> bool {
    let mut reached = vec![false; nodes];
    let mut todo = Vec::new();
    let mut added = false;
    for start in std::iter::once(root).chain(sorted.iter().copied()) {
        if std::mem::replace(&mut reached[start as usize], true) {
            continue;
        }
        if start != root {
            edges.push((root, start));
            added = true;
        }
        todo.push(start);
        while let Some(at) = todo.pop() {
            for &child in children.of(at) {
                if !std::mem::replace(&mut reached[child as usize], true) {
                    todo.push(child);
                }
            }
        }
    }
    added
}
