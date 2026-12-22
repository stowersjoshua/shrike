//! Date changes and what they do to linked tasks.
//!
//! Only what the user moved becomes an edit. Wrike moves the dependents, so their new dates are an
//! estimate for the preview (`docs/adr/2026-12-21-dates-decided-by-server.md`).

use model::calendar::{MAX_DURATION, add_days, days_between};
use model::{Edit, EditBatch, Link, LinkId, LinkKind, MINUTES_PER_DAY, Schedule, TaskId};

use crate::work::WorkLine;
use crate::{Days, End, LinkRefusal, Plan, Point, date_of};

/// What a drag or a key does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Change {
    Move,
    Start,
    Due,
    /// Gives dates to an unscheduled task.
    Schedule,
    /// Moves everything that is linked to the task, directly or not, and keeps the gaps.
    Chain,
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// The task under the pointer.
    Dragged,
    /// Moves with it as part of the chain.
    Chain,
    /// Our guess of what Wrike will do. Not sent.
    Estimate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskChange {
    pub task: TaskId,
    pub from: Schedule,
    pub to: Schedule,
    pub role: Role,
}

/// A link being dragged from a handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingLink {
    pub end: End,
    /// From the handle to the pointer.
    pub line: [Point; 2],
    /// The bar under the pointer with the end the link would join.
    pub target: Option<(TaskId, End)>,
    /// The new link's kind, or why it is not possible. `None` while over nothing.
    pub verdict: Option<Result<LinkKind, LinkRefusal>>,
}

/// The result of a change before it is made. Never stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub change: Change,
    pub task: TaskId,
    /// Sorted by task. The dragged task is always included, even if its dates are the same.
    changes: Vec<TaskChange>,
    /// Dependents that Wrike may move, with or without an estimate. Sorted.
    may_move: Vec<TaskId>,
    /// Whether each link of a changed task would be contradicted by the new dates. Sorted.
    conflicts: Vec<(LinkId, bool)>,
    /// The new start is later than all links to the task need. Wrike then holds that start, so
    /// the task will not follow if its predecessors move earlier.
    pub holds_start: bool,
    pub link: Option<PendingLink>,
}

impl Preview {
    fn new(plan: &Plan, change: Change, task: TaskId, mut changes: Vec<TaskChange>) -> Self {
        let mut may_move = Vec::new();
        let mut holds_start = false;
        if change != Change::Chain && changes.iter().any(|c| c.from != c.to) {
            may_move = estimate_dependents(plan, task, &mut changes);
            let own = changes.iter().find(|c| c.task == task);
            holds_start = own.is_some_and(|c| c.to.start() > c.from.start() && is_late(plan, c));
        }
        changes.sort_unstable_by_key(|c| c.task);
        let conflicts = conflicts(plan, &changes);
        Self { change, task, changes, may_move, conflicts, holds_start, link: None }
    }

    pub(crate) fn linking(task: TaskId, link: PendingLink) -> Self {
        let (change, changes, may_move) = (Change::Link, Vec::new(), Vec::new());
        let (conflicts, holds_start) = (Vec::new(), false);
        Self { change, task, changes, may_move, conflicts, holds_start, link: Some(link) }
    }

    /// Every task drawn at new dates, estimates included.
    pub fn changes(&self) -> &[TaskChange] {
        &self.changes
    }

    pub fn may_move(&self) -> &[TaskId] {
        &self.may_move
    }

    pub fn change_of(&self, task: TaskId) -> Option<&TaskChange> {
        self.changes.binary_search_by_key(&task, |c| c.task).ok().map(|at| &self.changes[at])
    }

    /// The dates to draw a task at, if they differ from the plan's.
    pub fn schedule(&self, task: TaskId) -> Option<&Schedule> {
        self.change_of(task).filter(|c| c.from != c.to).map(|c| &c.to)
    }

    /// Whether a link would be contradicted. `None` if the preview changes neither of its ends.
    pub fn conflict(&self, link: LinkId) -> Option<bool> {
        let at = self.conflicts.binary_search_by_key(&link, |c| c.0).ok()?;
        Some(self.conflicts[at].1)
    }

    /// The edits to submit, without estimates. `None` if nothing would change.
    pub fn batch(&self, plan: &Plan) -> Option<EditBatch> {
        if let Some(link) = self.link {
            let ((other, _), Some(Ok(kind))) = (link.target?, link.verdict) else { return None };
            let edit = Edit::AddLink { predecessor: self.task, successor: other, kind, lag: 0 };
            let label = format!("Link {} to {}", quoted(plan, self.task), quoted(plan, other));
            return Some(EditBatch::one(label, edit));
        }
        let own = self.changes.iter().filter(|c| c.role != Role::Estimate && c.from != c.to);
        let mut own: Vec<&TaskChange> = own.collect();
        if own.len() > 1 {
            // Wrike moves dependents after every edit. With predecessors first, each task still
            // gets its own dates last.
            let mut place = vec![0; plan.tasks().len()];
            let order = plan.graph.components(|_| true).order;
            order.iter().rev().enumerate().for_each(|(at, task)| place[*task as usize] = at);
            own.sort_by_key(|c| plan.position(c.task).map(|at| place[at as usize]));
        }
        let edits: Vec<Edit> = own.iter().map(|c| Edit::SetSchedule(c.task, c.to)).collect();
        let title = quoted(plan, self.task);
        let label = match (edits.len(), self.change) {
            (0, _) => return None,
            (_, Change::Start) => format!("Change start date of {title}"),
            (_, Change::Due) => format!("Change due date of {title}"),
            (_, Change::Schedule) => format!("Schedule {title}"),
            (1, _) => format!("Move {title}"),
            (count, _) => format!("Move {count} tasks"),
        };
        Some(EditBatch { label, edits })
    }
}

/// Checks the links of every task with new dates. `changes` must be sorted.
fn conflicts(plan: &Plan, changes: &[TaskChange]) -> Vec<(LinkId, bool)> {
    let line = WorkLine::new(plan);
    let schedule = |at: u32| {
        let task = plan.at(at);
        let change = changes.binary_search_by_key(&task.id, |c| c.task);
        change.map_or(&task.schedule, |found| &changes[found].to)
    };
    let mut conflicts = Vec::new();
    for change in changes.iter().filter(|c| c.from != c.to) {
        let Some(at) = plan.position(change.task) else { continue };
        let after = plan.graph.successors(at).map(|(link, next)| (link, at, next));
        let before = plan.graph.predecessors(at).map(|(link, previous)| (link, previous, at));
        for (link, from, to) in after.chain(before) {
            let link = &plan.links()[link as usize];
            let ends = [(from, schedule(from)), (to, schedule(to))];
            conflicts.push((link.id, contradicts(plan, &line, link, ends)));
        }
    }
    conflicts.sort_unstable();
    conflicts.dedup();
    conflicts
}

/// Whether these dates of the predecessor and the successor contradict their link. Only active
/// tasks count, because Wrike leaves the others where they are.
pub(crate) fn contradicts(
    plan: &Plan,
    line: &WorkLine<'_>,
    link: &Link,
    [(from, before), (to, after)]: [(u32, &Schedule); 2],
) -> bool {
    plan.is_active(from)
        && plan.is_active(to)
        && line.slack(before, after, link).is_some_and(|slack| slack < 0)
}

fn quoted(plan: &Plan, task: TaskId) -> String {
    plan.task(task).map_or_else(|| "task".into(), |t| format!("“{}”", t.title))
}

/// Date changes from the keyboard, in working days. Negative goes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Move(i64),
    /// Moves the due date only, never before the start.
    Due(i64),
    Chain(i64),
}

/// Works out a keyboard command. Submit [`Preview::batch`] and announce the preview.
/// `None` if the task is gone or has no dates.
pub fn nudge(plan: &Plan, task: TaskId, command: Command) -> Option<Preview> {
    let schedule = plan.task(task)?.schedule;
    schedule.span()?;
    let calendar = plan.calendar();
    Some(match command {
        Command::Move(days) => replace(plan, Change::Move, task, calendar.move_by(schedule, days))?,
        Command::Due(days) => {
            let to = match schedule {
                Schedule::Planned { due, work_on_weekends, .. } if days != 0 => {
                    let last = calendar.days(work_on_weekends).step(due.date(), days);
                    calendar.resize_due(schedule, last)
                }
                _ => calendar.move_by(schedule, days),
            };
            replace(plan, Change::Due, task, to)?
        }
        Command::Chain(days) => chain(plan, task, move_along(plan, schedule, days), days)?,
    })
}

/// Moves a task by calendar days, as the pointer does. It snaps to a working day in the direction
/// of the move.
pub(crate) fn drag_by(plan: &Plan, task: TaskId, days: i32, whole_chain: bool) -> Option<Preview> {
    let schedule = plan.task(task)?.schedule;
    let first = Days::of(&schedule)?.start;
    let calendar = plan.calendar();
    let day = calendar.snap(&schedule, date_of(first), date_of(first + days));
    let to = calendar.move_to(schedule, day);
    if !whole_chain {
        return replace(plan, Change::Move, task, to);
    }
    chain(plan, task, to, WorkLine::new(plan).days_between(first, Days::of(&to)?.start))
}

/// Previews one task with new dates.
pub(crate) fn replace(plan: &Plan, change: Change, task: TaskId, to: Schedule) -> Option<Preview> {
    let from = plan.task(task)?.schedule;
    let changes = vec![TaskChange { task, from, to, role: Role::Dragged }];
    Some(Preview::new(plan, change, task, changes))
}

/// Moves the task to its new dates and every active task linked to it by the same number of days.
fn chain(plan: &Plan, task: TaskId, to: Schedule, days: i64) -> Option<Preview> {
    let start = plan.position(task)?;
    let mut seen = vec![false; plan.tasks().len()];
    seen[start as usize] = true;
    let mut todo = vec![start];
    let mut changes = Vec::new();
    while let Some(at) = todo.pop() {
        let from = plan.at(at).schedule;
        let (to, role) = if at == start {
            (to, Role::Dragged)
        } else {
            (move_along(plan, from, days), Role::Chain)
        };
        changes.push(TaskChange { task: plan.at(at).id, from, to, role });
        let linked = plan.graph.successors(at).chain(plan.graph.predecessors(at));
        for (_, next) in linked {
            if plan.is_active(next) && !std::mem::replace(&mut seen[next as usize], true) {
                todo.push(next);
            }
        }
    }
    Some(Preview::new(plan, Change::Chain, task, changes))
}

/// Moves one task of a chain. A week has seven days for a task that is worked on at weekends and
/// five for the others, so all of them move by the usual working days: its days off have to pass
/// for it too, or it would fall behind the tasks around it. A Saturday stays the day after Friday.
fn move_along(plan: &Plan, schedule: Schedule, working_days: i64) -> Schedule {
    let calendar = plan.calendar();
    match schedule {
        Schedule::Planned { start, work_on_weekends: true, .. } if working_days != 0 => {
            let days = calendar.days(false);
            let base = days.on_or_before(start.date());
            let after = days_between(base, start.date());
            calendar.move_to(schedule, add_days(days.step(base, working_days), after))
        }
        _ => calendar.move_by(schedule, working_days),
    }
}

/// Whether a task has links to it and starts later than any of them needs.
fn is_late(plan: &Plan, change: &TaskChange) -> bool {
    let line = WorkLine::new(plan);
    let Some(at) = plan.position(change.task) else { return false };
    let links = plan.graph.predecessors(at).filter(|(_, from)| plan.is_active(*from));
    let room = links.filter_map(|(link, from)| {
        line.slack(&plan.at(from).schedule, &change.to, &plan.links()[link as usize])
    });
    room.min().is_some_and(|room| room > 0)
}

/// Finds the active tasks after `task` and adds estimates for those whose links no longer hold.
/// Milestones stay where they are, as in Wrike, and stop the wave.
fn estimate_dependents(plan: &Plan, task: TaskId, changes: &mut Vec<TaskChange>) -> Vec<TaskId> {
    let Some(start) = plan.position(task) else { return Vec::new() };
    let follows =
        |at: u32| plan.is_active(at) && matches!(plan.at(at).schedule, Schedule::Planned { .. });
    let mut downstream = vec![false; plan.tasks().len()];
    let mut todo = vec![start];
    while let Some(at) = todo.pop() {
        for (_, next) in plan.graph.successors(at) {
            if next != start
                && follows(next)
                && !std::mem::replace(&mut downstream[next as usize], true)
            {
                todo.push(next);
            }
        }
    }

    let line = WorkLine::new(plan);
    let mut moved: Vec<Option<Schedule>> = vec![None; plan.tasks().len()];
    moved[start as usize] = changes.iter().find(|c| c.task == task).map(|c| c.to);
    let groups = plan.graph.components(|at| at == start || downstream[at as usize]);
    let mut may_move = Vec::new();
    for &at in groups.order.iter().rev().filter(|&&at| at != start) {
        let current = plan.at(at);
        may_move.push(current.id);
        let links = || {
            let links = plan.graph.predecessors(at);
            links.map(|(link, from)| (&plan.links()[link as usize], from))
        };
        // Wrike ignores start-to-start links of a task that also has finish-to-finish ones.
        let finish_only = links().any(|(link, _)| link.kind == LinkKind::FinishToFinish);
        let missing = links()
            .filter(|(link, _)| !(finish_only && link.kind == LinkKind::StartToStart))
            .filter_map(|(link, from)| {
                Some(-line.slack(moved[from as usize].as_ref()?, &current.schedule, link)?)
            })
            .max()
            .unwrap_or(0);
        if missing > 0 {
            let days = missing.saturating_add(MINUTES_PER_DAY - 1) / MINUTES_PER_DAY;
            let days = days.min(MAX_DURATION / MINUTES_PER_DAY); // More is broken data.
            let to = plan.calendar().move_by(current.schedule, days);
            moved[at as usize] = Some(to);
            let from = current.schedule;
            changes.push(TaskChange { task: current.id, from, to, role: Role::Estimate });
        }
    }
    may_move.sort_unstable();
    may_move
}
