//! Date changes and what they do to linked tasks.
//!
//! Only what the user moved becomes an edit. Wrike moves the dependents, so their new dates are an
//! estimate for the preview (`docs/adr/2026-12-21-dates-decided-by-server.md`).

use std::collections::HashMap;

use jiff::civil::Date;
use model::calendar::MAX_DURATION;
use model::{Edit, EditBatch, Link, LinkId, LinkKind, MINUTES_PER_DAY, Schedule, TaskId};

use crate::range::{LONGEST_DAYS, Limit, Stop, inside, passed};
use crate::together::{Moved, RoomChange, move_all};
use crate::work::{WorkLine, move_by, step};
use crate::{Days, End, LinkRefusal, Plan, Point, Rows, date_of};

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
    /// Moves with it because it is selected too.
    Selected,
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
    /// Working days that it moves on beyond the others, to stay behind them. Zero for most.
    pub extra: i64,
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
    /// A new start is later than all links to the task need. Wrike then holds that start, so
    /// the task will not follow if its predecessors move earlier.
    pub holds_start: bool,
    /// The working days that several tasks move by. Zero for a change of one.
    pub days: i64,
    /// Selected tasks that stay because they have no dates.
    pub without_dates: usize,
    /// Why it does not go further.
    pub stopped: Option<Stop>,
    /// Links between moved tasks that get more or less room. Sorted.
    rooms: Vec<RoomChange>,
    pub link: Option<PendingLink>,
}

impl Preview {
    fn new(plan: &Plan, change: Change, task: TaskId, moved: Moved) -> Self {
        let Moved { mut changes, days, stopped, rooms } = moved;
        let mut may_move = Vec::new();
        let mut holds_start = false;
        if change != Change::Chain && changes.iter().any(|c| c.from != c.to) {
            let own = changes.len();
            may_move = estimate_dependents(plan, &mut changes);
            holds_start = is_held(plan, &changes, own);
        }
        changes.sort_unstable_by_key(|c| c.task);
        let conflicts = conflicts(plan, &changes);
        let (without_dates, link) = (0, None);
        Self {
            change,
            task,
            changes,
            may_move,
            conflicts,
            holds_start,
            days,
            without_dates,
            stopped,
            rooms,
            link,
        }
    }

    pub(crate) fn linking(task: TaskId, link: PendingLink) -> Self {
        Self {
            change: Change::Link,
            task,
            changes: Vec::new(),
            may_move: Vec::new(),
            conflicts: Vec::new(),
            holds_start: false,
            days: 0,
            without_dates: 0,
            stopped: None,
            rooms: Vec::new(),
            link: Some(link),
        }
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

    /// Every task that the user moves, estimates left out.
    pub fn own(&self) -> impl Iterator<Item = &TaskChange> {
        self.changes.iter().filter(|c| c.role != Role::Estimate)
    }

    /// How many selected tasks move, the dragged one included.
    pub fn selected(&self) -> usize {
        self.own().filter(|c| c.role != Role::Chain).count()
    }

    /// How many moved tasks have no row, because a filter or a closed row hides them.
    pub fn hidden(&self, rows: &Rows) -> usize {
        self.own().filter(|c| rows.rows_of(c.task).next().is_none()).count()
    }

    /// Links between moved tasks that get more or less room, because one of them works at
    /// weekends and the other does not.
    pub fn rooms(&self) -> &[RoomChange] {
        &self.rooms
    }

    pub fn room(&self, link: LinkId) -> Option<&RoomChange> {
        self.rooms.binary_search_by_key(&link, |room| room.link).ok().map(|at| &self.rooms[at])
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
        let mut own: Vec<&TaskChange> = self.own().filter(|c| c.from != c.to).collect();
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
    nudge_all(plan, task, &[], command)
}

/// The same for several selected tasks. `task` is the one that the preview is about. A due date
/// is changed for that one only.
pub fn nudge_all(
    plan: &Plan,
    task: TaskId,
    selected: &[TaskId],
    command: Command,
) -> Option<Preview> {
    let schedule = plan.task(task)?.schedule;
    schedule.span()?;
    match command {
        Command::Move(days) => together(plan, task, selected, days, None, false),
        Command::Chain(days) => together(plan, task, selected, days, None, true),
        Command::Due(days) => {
            let Schedule::Planned { due, work_on_weekends, .. } = schedule else {
                let mut moved = together(plan, task, &[], days, None, false)?;
                moved.change = Change::Due;
                return Some(moved);
            };
            if days == 0 {
                return replace(plan, Change::Due, task, schedule, None);
            }
            resize(
                plan,
                task,
                End::Finish,
                step(plan.calendar(), work_on_weekends, due.date(), days),
            )
        }
    }
}

/// Moves a task, and what is selected with it, by calendar days, as the pointer does. It snaps to
/// a working day in the direction of the move, and the others move by as many working days.
pub(crate) fn drag_by(
    plan: &Plan,
    task: TaskId,
    selected: &[TaskId],
    days: i32,
    whole_chain: bool,
) -> Option<Preview> {
    let schedule = plan.task(task)?.schedule;
    let first = Days::of(&schedule)?.start;
    let calendar = plan.calendar();
    let day = calendar.snap(&schedule, date_of(first), date_of(first.saturating_add(days)));
    let to = calendar.move_to(schedule, day);
    let days = WorkLine::new(plan).days_between(first, Days::of(&to)?.start);
    together(plan, task, selected, days, Some(to), whole_chain)
}

/// Moves one edge of a bar to a working day, or as far as Wrike accepts.
pub(crate) fn resize(plan: &Plan, task: TaskId, end: End, day: Date) -> Option<Preview> {
    let schedule = plan.task(task)?.schedule;
    let Schedule::Planned { start, due, work_on_weekends, .. } = schedule else { return None };
    let calendar = plan.calendar();
    let (day, limit) = inside(&calendar.days(work_on_weekends), day);
    let (change, (to, longest)) = match end {
        End::Start => {
            let resized = |day| calendar.resize_start(schedule, day);
            (Change::Start, not_too_long(plan, work_on_weekends, due.date(), day, resized))
        }
        End::Finish => {
            let resized = |day| calendar.resize_due(schedule, day);
            (Change::Due, not_too_long(plan, work_on_weekends, start.date(), day, resized))
        }
    };
    // The other edge is where Wrike accepts none, so no place of this one helps.
    let (to, refused) = match passed(&to).filter(|_| to != schedule) {
        Some(limit) => (schedule, Some(limit)),
        None => (to, None),
    };
    let limit = refused.or(longest).or(limit);
    replace(plan, change, task, to, limit.map(|limit| Stop { limit, task }))
}

/// Gives a task the days from one to the other, in either order.
pub(crate) fn schedule(plan: &Plan, task: TaskId, a: Date, b: Date) -> Option<Preview> {
    let calendar = plan.calendar();
    let days = calendar.days(false);
    let ((a, before), (b, after)) = (inside(&days, a), inside(&days, b));
    let (to, longest) = not_too_long(plan, false, a, b, |day| calendar.plan(a, day, false));
    let limit = longest.or(after).or(before).map(|limit| Stop { limit, task });
    replace(plan, Change::Schedule, task, to, limit)
}

/// The dates for `day`, or for the day closest to it at which the task is not longer than Wrike
/// accepts. `fixed` is the day of the end that stays.
fn not_too_long(
    plan: &Plan,
    weekends: bool,
    fixed: Date,
    day: Date,
    dates: impl Fn(Date) -> Schedule,
) -> (Schedule, Option<Limit>) {
    let too_long = |to: &Schedule| passed(to) == Some(Limit::Longest);
    let to = dates(day);
    if !too_long(&to) {
        return (to, None);
    }
    let away = if day < fixed { -1 } else { 1 };
    // One day more than fits when both ends are whole days. Others can need all of it.
    let mut day = step(plan.calendar(), weekends, fixed, away * LONGEST_DAYS);
    let mut to = dates(day);
    while too_long(&to) && day != fixed {
        day = step(plan.calendar(), weekends, day, -away);
        to = dates(day);
    }
    (to, Some(Limit::Longest))
}

/// Previews one task with new dates.
fn replace(
    plan: &Plan,
    change: Change,
    task: TaskId,
    to: Schedule,
    stopped: Option<Stop>,
) -> Option<Preview> {
    let from = plan.task(task)?.schedule;
    let own = TaskChange { task, from, to, role: Role::Dragged, extra: 0 };
    Some(Preview::new(plan, change, task, Moved::one(own, stopped)))
}

/// Moves the task, the selected ones and, for a chain, every active task linked to one of them.
fn together(
    plan: &Plan,
    task: TaskId,
    selected: &[TaskId],
    days: i64,
    dragged: Option<Schedule>,
    whole_chain: bool,
) -> Option<Preview> {
    let start = plan.position(task)?;
    let mut seen = vec![false; plan.tasks().len()];
    seen[start as usize] = true;
    let mut members = vec![(start, Role::Dragged)];
    let mut without_dates = 0;
    for at in selected.iter().filter_map(|id| plan.position(*id)) {
        if std::mem::replace(&mut seen[at as usize], true) {
            continue;
        }
        if plan.at(at).schedule.span().is_some() {
            members.push((at, Role::Selected));
        } else {
            without_dates += 1;
        }
    }
    let mut next = if whole_chain { 0 } else { members.len() };
    while let Some(&(at, _)) = members.get(next) {
        next += 1;
        for (_, linked) in plan.graph.successors(at).chain(plan.graph.predecessors(at)) {
            if plan.is_active(linked) && !std::mem::replace(&mut seen[linked as usize], true) {
                members.push((linked, Role::Chain));
            }
        }
    }
    let change = if whole_chain { Change::Chain } else { Change::Move };
    let moved = move_all(plan, &members, days, dragged);
    Some(Preview { without_dates, ..Preview::new(plan, change, task, moved) })
}

/// Whether a moved task gets more room after the tasks it waits for than its links need.
/// The first `own` changes are the user's, the others are estimates.
fn is_held(plan: &Plan, changes: &[TaskChange], own: usize) -> bool {
    let line = WorkLine::new(plan);
    let moved: HashMap<TaskId, &Schedule> = changes.iter().map(|c| (c.task, &c.to)).collect();
    changes[..own].iter().filter(|c| c.to.start() > c.from.start()).any(|change| {
        let Some(at) = plan.position(change.task) else { return false };
        let links = || {
            let links = plan.graph.predecessors(at).filter(|(_, from)| plan.is_active(*from));
            links.map(|(link, from)| (plan.at(from), &plan.links()[link as usize]))
        };
        let after = links().filter_map(|(from, link)| {
            let dates = moved.get(&from.id).copied().unwrap_or(&from.schedule);
            line.slack(dates, &change.to, link)
        });
        let Some(after) = after.min().filter(|room| *room > 0) else { return false };
        let before =
            links().filter_map(|(from, link)| line.slack(&from.schedule, &change.from, link));
        before.min().is_none_or(|before| after > before)
    })
}

/// Finds the active tasks after the moved ones and adds estimates for those whose links no longer hold.
/// Milestones stay where they are, as in Wrike, and stop the wave.
fn estimate_dependents(plan: &Plan, changes: &mut Vec<TaskChange>) -> Vec<TaskId> {
    let follows =
        |at: u32| plan.is_active(at) && matches!(plan.at(at).schedule, Schedule::Planned { .. });
    let mut moved: Vec<Option<Schedule>> = vec![None; plan.tasks().len()];
    let mut todo = Vec::new();
    for change in changes.iter() {
        let Some(at) = plan.position(change.task) else { continue };
        moved[at as usize] = Some(change.to);
        todo.push(at);
    }
    // The user's own dates stand, so the wave passes around these tasks.
    let mut own = vec![false; plan.tasks().len()];
    todo.iter().for_each(|at| own[*at as usize] = true);
    let mut downstream = vec![false; plan.tasks().len()];
    while let Some(at) = todo.pop() {
        for (_, next) in plan.graph.successors(at) {
            if !own[next as usize]
                && follows(next)
                && !std::mem::replace(&mut downstream[next as usize], true)
            {
                todo.push(next);
            }
        }
    }

    let line = WorkLine::new(plan);
    let groups = plan.graph.components(|at| downstream[at as usize]);
    let mut may_move = Vec::new();
    for &at in groups.order.iter().rev() {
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
            let from = current.schedule;
            let to = move_by(plan.calendar(), from, days);
            moved[at as usize] = Some(to);
            changes.push(TaskChange { task: current.id, from, to, role: Role::Estimate, extra: 0 });
        }
    }
    may_move.sort_unstable();
    may_move
}
