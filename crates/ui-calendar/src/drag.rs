//! Dragging: what is held, where it would go, and storing it when it is dropped.

use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use model::limits::{self, Limit};
use model::{Edit, EditBatch, Schedule, TaskId};
use ui_kit::format;

use crate::canvas::Canvas;
use crate::layout::{Day, Grid, Grip, Hit, Lanes, Segment, Span, Week, week_of};
use crate::moves;
use crate::plan::{Entry, Plan};

/// How close to the upper or lower edge a drag begins to scroll, and how fast at most, in weeks
/// per second.
const EDGE: f64 = 26.0;
const SPEED: f64 = 7.0;
/// How long the reason for a refusal stays.
const NOTE: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Moves or resizes a bar.
    Bar(Grip),
    /// Gives dates to a task from the list beside the grid.
    Place,
    /// Chooses days for a new task.
    Range,
}

#[derive(Clone, Debug)]
pub struct Change {
    pub task: TaskId,
    pub to: Schedule,
}

/// Something held by the pointer, or just dropped and not yet stored.
pub struct Drag {
    pub kind: Kind,
    /// The task under the pointer, with the dates it had.
    task: Option<(TaskId, Schedule)>,
    pub from: Day,
    pub to: Day,
    /// The new dates of every task that moves. Without those that stay where they are.
    pub changes: Vec<Change>,
    /// Why this cannot be dropped here. There are no changes then.
    refused: Option<Limit>,
    pub pointer: (f64, f64),
    lane: usize,
    /// Over the grid. A task from the list is not, at first.
    pub is_over: bool,
    /// Shown until the change arrives, so that the bar does not jump back for a moment.
    is_dropped: bool,
}

impl Drag {
    fn new(kind: Kind, task: Option<(TaskId, Schedule)>, from: Day) -> Self {
        Self {
            kind,
            task,
            from,
            to: from,
            changes: Vec::new(),
            refused: None,
            pointer: (0.0, 0.0),
            lane: 0,
            is_over: false,
            is_dropped: false,
        }
    }

    /// The new dates of the task under the pointer, or of the new task.
    fn result(&self, plan: &Plan) -> Option<Schedule> {
        match self.task {
            None => {
                let (from, to) = (plan.days.date(self.from), plan.days.date(self.to));
                Some(plan.calendar.plan(from, to, false))
            }
            Some((task, before)) => {
                let change = self.changes.iter().find(|change| change.task == task);
                Some(change.map_or(before, |change| change.to))
            }
        }
    }

    /// First and last day of the result.
    pub fn days(&self, plan: &Plan) -> Option<(Day, Day)> {
        let (first, last) = self.result(plan)?.span()?;
        Some((plan.days.number(first), plan.days.number(last)))
    }

    /// The new dates, to show next to the pointer, or why there are none.
    pub fn note(&self, plan: &Plan) -> Option<String> {
        if let Some(reason) = self.refused {
            return Some(reason.to_string());
        }
        let result = self.result(plan).filter(|_| !self.is_dropped)?;
        let dates = format::schedule(&result, plan.days.date(plan.today));
        Some(match self.changes.len() {
            0 | 1 => dates,
            count => format!("{dates} · {}", format::count(count, "task")),
        })
    }

    /// The bars at their new place. They keep apart from each other, and begin at the lane under
    /// the pointer.
    pub fn ghosts(&self, plan: &Plan, grid: &Grid) -> Vec<(Week, Segment, Entry)> {
        let mut entries = Vec::new();
        let mut spans = Vec::new();
        for change in &self.changes {
            let known = plan.position(change.task).map(|at| &plan.entries[at]);
            let Some(entry) = known.or_else(|| plan.undated(change.task)) else { continue };
            let Some((first, last)) = change.to.span() else { continue };
            let (first, last) = (plan.days.number(first), plan.days.number(last));
            spans.push(Span { task: change.task, first, last, is_summary: false });
            entries.push(Entry { schedule: change.to, is_overdue: false, ..entry.clone() });
        }
        let lanes = Lanes::new(&spans);
        let lowest = grid.metrics.capacity(grid.row) - 1;
        let mut ghosts = Vec::new();
        for week in grid.weeks() {
            for segment in lanes.week(week) {
                let lane = (segment.lane + self.lane).min(lowest);
                ghosts.push((week, Segment { lane, ..*segment }, entries[segment.span].clone()));
            }
        }
        ghosts
    }
}

impl Canvas {
    pub fn is_dragging(&self) -> bool {
        self.imp().drag.borrow().as_ref().is_some_and(|drag| !drag.is_dropped)
    }

    /// A button was pressed, which can become a drag.
    pub fn begin_press(&self) {
        self.imp().is_let_go.set(false);
    }

    /// Whether the drag of this press was canceled, so that moving on must not start another.
    pub fn is_let_go(&self) -> bool {
        self.imp().is_let_go.get()
    }

    /// Takes hold of what is at a point. False if that cannot be dragged.
    pub fn lift(&self, at: (f64, f64)) -> bool {
        let plan = self.plan();
        let drag = match self.hit(at) {
            Hit::Bar { span, grip, day } => {
                let task = (plan.spans[span].task, plan.entries[span].schedule);
                Drag::new(Kind::Bar(grip), Some(task), day)
            }
            Hit::Day(day) => Drag::new(Kind::Range, None, day),
            Hit::More(_) => return false,
        };
        let name = match drag.kind {
            Kind::Bar(Grip::Body) => "grabbing",
            Kind::Bar(_) => "ew-resize",
            _ => "cell",
        };
        self.set_cursor_from_name(Some(name));
        self.imp().drag.replace(Some(drag));
        true
    }

    /// Takes a task from the list beside the grid. [`drag_to`](Self::drag_to) follows.
    pub fn lift_undated(&self, task: TaskId) {
        let plan = self.plan();
        let schedule = plan.undated(task).map(|entry| entry.schedule);
        let Some(schedule) = schedule else { return };
        self.imp().drag.replace(Some(Drag::new(Kind::Place, Some((task, schedule)), plan.today)));
    }

    /// The pointer moved. `None` means that it is not over the grid.
    pub fn drag_to(&self, at: Option<(f64, f64)>) {
        let (grid, plan) = (self.grid(), self.plan());
        let selected = self.context().map(|context| context.selection.ids()).unwrap_or_default();
        {
            let mut drag = self.imp().drag.borrow_mut();
            let Some(drag) = drag.as_mut().filter(|drag| !drag.is_dropped) else { return };
            drag.is_over = at.is_some();
            if let Some((x, y)) = at {
                drag.pointer = (x, y);
                drag.to = grid.day_at(x, y);
                let resizes = matches!(drag.kind, Kind::Bar(Grip::Start | Grip::Due));
                if !resizes || drag.changes.is_empty() {
                    drag.lane = grid.lane_at(y.clamp(0.0, (grid.height - 1.0).max(0.0)));
                }
                drag.changes = changes(drag, &plan, &selected);
                drag.refused = match drag.kind {
                    Kind::Range => drag.result(&plan).as_ref().and_then(limits::passed),
                    _ => refused(&drag.changes),
                };
                if drag.refused.is_some() {
                    drag.changes.clear();
                }
            }
        }
        self.scroll_at_edge();
        self.queue_draw();
    }

    /// The grid moved under the pointer.
    pub(crate) fn follow_pointer(&self) {
        let at = self.imp().drag.borrow().as_ref().filter(|d| d.is_over).map(|d| d.pointer);
        if at.is_some() {
            self.drag_to(at);
        }
    }

    pub fn cancel_drag(&self) {
        if self.is_dragging() {
            self.end_drag();
        }
    }

    fn end_drag(&self) {
        let ended = self.imp().drag.take();
        // What was dropped has nothing to do with a button that is pressed by now.
        if ended.is_some_and(|drag| !drag.is_dropped) {
            self.imp().is_let_go.set(true);
        }
        self.hover(self.imp().pointer.get());
        self.queue_draw();
    }

    /// Lets go of what is being dragged.
    pub fn drop_here(&self) {
        let (plan, Some(context)) = (self.plan(), self.context()) else { return };
        let imp = self.imp();
        let dropped = {
            let drag = imp.drag.borrow();
            let Some(drag) = drag.as_ref().filter(|drag| !drag.is_dropped) else { return };
            let reason = drag.refused.map(|limit| (limit.text(), drag.pointer));
            drag.is_over.then(|| (drag.kind, drag.from, drag.to, drag.changes.clone(), reason))
        };
        let Some((kind, from, to, changes, reason)) = dropped else {
            self.end_drag();
            return;
        };
        if let Some((reason, at)) = reason {
            self.end_drag();
            self.explain(reason, at);
            return;
        }
        if kind == Kind::Range {
            self.end_drag();
            self.new_task(from, to);
            return;
        }
        let Some((done, batch)) = describe_drop(kind, &changes, &plan) else {
            self.end_drag();
            return;
        };
        if let Some(change) = changes.first()
            && let Some((first, last)) = change.to.span()
        {
            // The cursor goes along.
            let (first, last) = (plan.days.number(first), plan.days.number(last));
            imp.day.set(to.clamp(first, last));
        }
        if let Some(drag) = imp.drag.borrow_mut().as_mut() {
            drag.is_dropped = true;
        }
        self.set_cursor_from_name(None);
        self.queue_draw();
        if let (Kind::Place, Some(change)) = (kind, changes.first()) {
            context.selection.select_only(change.task);
        }
        self.submit(done, batch);
    }

    /// Shows for a moment why something was not done, and reads it out.
    pub fn explain(&self, reason: &'static str, at: (f64, f64)) {
        ui_kit::announce(self, reason);
        self.imp().note.set(Some((reason, at)));
        self.queue_draw();
        let weak = self.downgrade();
        let hide = move || {
            if let Some(this) = weak.upgrade() {
                this.imp().note_timer.take();
                this.forget_note();
            }
        };
        let timer = glib::timeout_add_local_once(NOTE, hide);
        if let Some(old) = self.imp().note_timer.replace(Some(timer)) {
            old.remove();
        }
    }

    pub fn forget_note(&self) {
        if let Some(timer) = self.imp().note_timer.take() {
            timer.remove();
        }
        if self.imp().note.take().is_some() {
            self.queue_draw();
        }
    }

    /// Stores a change. What was dropped stays where it is until the tasks are updated.
    pub fn submit(&self, done: String, batch: EditBatch) {
        let Some(context) = self.context() else { return };
        let (edits, weak) = (context.edits.clone(), self.downgrade());
        glib::spawn_future_local(async move {
            let stored = edits.submit_and_wait(done, batch).await.is_some();
            if stored {
                // Usually the changed tasks are here long before.
                glib::timeout_future(Duration::from_millis(500)).await;
            }
            if let Some(this) = weak.upgrade() {
                let waits = this.imp().drag.borrow().as_ref().is_some_and(|d| d.is_dropped);
                if waits {
                    this.end_drag();
                }
            }
        });
    }

    /// Other tasks are shown now.
    pub(crate) fn plan_changed(&self) {
        let imp = self.imp();
        let plan = self.plan();
        imp.hover.set(None);
        let layout = self.week(week_of(imp.day.get()));
        if layout.layout.more[crate::layout::column_of(imp.day.get())] == 0 {
            imp.on_more.set(false);
        }
        let is_stale = imp.drag.borrow().as_ref().is_some_and(|drag| {
            let now = |task| match drag.kind {
                Kind::Place => plan.undated(task).map(|entry| entry.schedule),
                _ => plan.position(task).map(|at| plan.entries[at].schedule),
            };
            drag.is_dropped || drag.task.is_some_and(|(task, before)| now(task) != Some(before))
        });
        if is_stale {
            self.end_drag();
        } else {
            self.follow_pointer();
        }
    }

    /// Scrolls for as long as something is held near the upper or lower edge.
    fn scroll_at_edge(&self) {
        let imp = self.imp();
        if self.edge_speed() == 0.0 || imp.edge_scroll.borrow().is_some() {
            return;
        }
        let last = std::cell::Cell::new(None);
        let id = self.add_tick_callback(move |this, clock| {
            let speed = this.edge_speed();
            if speed == 0.0 {
                // Forgotten, not removed: returning Break already does that.
                drop(this.imp().edge_scroll.take());
                return glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            let seconds = last.replace(Some(now)).map_or(0.0, |last| (now - last) as f64 / 1e6);
            this.scroll_to((this.top() + speed * seconds.min(0.1)).max(0.0), false);
            glib::ControlFlow::Continue
        });
        imp.edge_scroll.replace(Some(id));
    }

    /// Weeks per second, negative for up.
    fn edge_speed(&self) -> f64 {
        let imp = self.imp();
        let drag = imp.drag.borrow();
        let Some(drag) = drag.as_ref().filter(|drag| drag.is_over && !drag.is_dropped) else {
            return 0.0;
        };
        let (y, height) = (drag.pointer.1, f64::from(self.height()));
        let depth = |distance: f64| ((EDGE - distance) / EDGE).clamp(0.0, 1.0);
        let slower = 130.0 / imp.row.get().max(130.0);
        (depth(height - y) - depth(y)) * SPEED * slower
    }
}

/// Why Wrike would refuse one of these changes. Tasks that move together do so all or not at all.
pub fn refused(changes: &[Change]) -> Option<Limit> {
    changes.iter().find_map(|change| limits::passed(&change.to))
}

/// The new dates of the task under the pointer, and of the other selected ones.
fn changes(drag: &Drag, plan: &Plan, selected: &[TaskId]) -> Vec<Change> {
    let Some((task, before)) = drag.task else { return Vec::new() };
    let (from, to) = (plan.days.date(drag.from), plan.days.date(drag.to));
    let grip = match drag.kind {
        Kind::Range => return Vec::new(),
        Kind::Place => {
            return vec![Change { task, to: plan.calendar.set_start(before, Some(to)) }];
        }
        Kind::Bar(grip) => grip,
    };
    if from == to {
        return Vec::new();
    }
    let lead = moves::dragged(&plan.calendar, before, grip, from, to);
    let mut all = vec![(task, before, lead)];
    if grip == Grip::Body && selected.contains(&task) {
        let days = moves::distance(&plan.calendar, before, from, to);
        let others = selected.iter().filter(|other| **other != task);
        all.extend(others.filter_map(|other| {
            let before = plan.entries[plan.position(*other)?].schedule;
            Some((*other, before, plan.calendar.move_by(before, days)))
        }));
    }
    let changed = all.into_iter().filter(|(_, before, to)| before != to);
    changed.map(|(task, _, to)| Change { task, to }).collect()
}

/// What to say, and the edits. `None` if nothing changes.
pub fn describe_drop(kind: Kind, changes: &[Change], plan: &Plan) -> Option<(String, EditBatch)> {
    let first = changes.first()?;
    let today = plan.days.date(plan.today);
    let known = plan.position(first.task).map(|at| &plan.entries[at]);
    let title = known.or_else(|| plan.undated(first.task)).map_or("task", |e| &e.title);
    let day = |date: Option<jiff::civil::Date>| {
        date.map_or_else(String::new, |date| format::short_date(date, today))
    };
    let start = day(first.to.start().or(first.to.due()));
    let (done, label) = match (kind, changes.len()) {
        (Kind::Bar(Grip::Start), 1) => {
            (format!("Start date set to {start}"), format!("Change start date of “{title}”"))
        }
        (Kind::Bar(Grip::Due), 1) => (
            format!("Due date set to {}", day(first.to.due())),
            format!("Change due date of “{title}”"),
        ),
        (Kind::Bar(Grip::Due), count) => {
            let tasks = format::count(count, "task");
            (format!("Due dates of {tasks} changed"), format!("Change due dates of {tasks}"))
        }
        (Kind::Place, _) => (format!("Scheduled for {start}"), format!("Schedule “{title}”")),
        (_, 1) => (format!("Moved to {start}"), format!("Move “{title}”")),
        (_, count) => {
            let tasks = format::count(count, "task");
            (format!("Moved {tasks}"), format!("Move {tasks}"))
        }
    };
    let edits = changes.iter().map(|change| Edit::SetSchedule(change.task, change.to)).collect();
    Some((done, EditBatch { label, edits }))
}
