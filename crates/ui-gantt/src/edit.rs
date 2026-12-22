//! From a preview to an edit. What a change does is worked out in `timeline`.

use std::time::Duration;

use gtk::glib;
use jiff::civil::Date;
use model::{Property, Task, TaskId};
use timeline::{Change, Command, Point, Preview, Rect, announce, dates, moved_text, nudge_all};
use ui_kit::copy::{self, Copied};
use ui_kit::{change, format};

use crate::canvas::Layer;
use crate::chart::Column;
use crate::view::Gantt;

/// A change by key is stored when no further key follows within this time, so that ten steps are
/// one edit and one step back.
const PAUSE: Duration = Duration::from_millis(450);
/// The store answers within milliseconds; after this the preview goes in any case.
const LONGEST_HOLD: Duration = Duration::from_secs(2);
const NOTE: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Move,
    Due,
    Chain,
}

/// What a key moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Movers {
    /// The task that the preview is about.
    task: TaskId,
    /// What moves with it. Stays the same until the change is stored.
    selected: Vec<TaskId>,
    kind: Kind,
}

/// A change by key that can still grow.
#[derive(Debug)]
pub struct Nudge {
    movers: Movers,
    days: i64,
    /// Waits for the next key. `None` while a popover asks for the number of days.
    timer: Option<glib::SourceId>,
}

impl Movers {
    fn preview(&self, plan: &timeline::Plan, days: i64) -> Option<Preview> {
        let command = match self.kind {
            Kind::Move => Command::Move(days),
            Kind::Due => Command::Due(days),
            Kind::Chain => Command::Chain(days),
        };
        nudge_all(plan, self.task, &self.selected, command)
    }

    /// How many tasks were chosen to move.
    pub fn count(&self) -> usize {
        self.selected.len().max(1)
    }
}

impl Gantt {
    /// What a key acts on: the selected tasks, or else the one at the cursor. A due date is
    /// changed for the cursor only.
    pub fn movers(&self, kind: Kind) -> Option<Movers> {
        let cursor = self.context.selection.cursor();
        let selected = if kind == Kind::Due { Vec::new() } else { self.context.selection.ids() };
        let chart = self.chart.borrow();
        let dated =
            |id: &TaskId| chart.plan.task(*id).is_some_and(|task| task.schedule.span().is_some());
        let at_cursor = cursor.filter(|id| selected.is_empty() || selected.contains(id));
        // The preview is about a task that has dates, if there is one.
        let task = at_cursor
            .filter(&dated)
            .or_else(|| selected.iter().copied().find(dated))
            .or(at_cursor)
            .or(cursor)?;
        Some(Movers { task, selected, kind })
    }

    /// Moves the chosen tasks by working days, a little more with each key.
    pub fn nudge_by(&self, kind: Kind, days: i64) {
        let Some(movers) = self.movers(kind) else { return };
        let same = self.nudge.borrow().as_ref().is_some_and(|nudge| nudge.movers == movers);
        if !same {
            self.finish_nudge();
        }
        let before = self.nudge.take();
        let before = before.map_or(0, |nudge| {
            if let Some(timer) = nudge.timer {
                timer.remove();
            }
            nudge.days
        });
        let (total, preview) = {
            let chart = self.chart.borrow();
            let preview = movers.preview(&chart.plan, before + days);
            let dates = |preview: &Option<Preview>| {
                let own = preview.iter().flat_map(Preview::own);
                own.map(|change| change.to).collect::<Vec<_>>()
            };
            // A due date stops at the start, and everything where Wrike's dates end. Steps beyond
            // that must not count, or the way back would begin with as many keys that do nothing.
            let stuck = dates(&preview) == dates(&movers.preview(&chart.plan, before));
            (if stuck { before } else { before + days }, preview)
        };
        if self.show_nudge(movers, total, preview) {
            let finish = self.call(|this| {
                if let Some(nudge) = this.nudge.borrow_mut().as_mut() {
                    nudge.timer = None; // It is running right now.
                }
                this.store_nudge();
            });
            if let Some(nudge) = self.nudge.borrow_mut().as_mut() {
                nudge.timer = Some(glib::timeout_add_local_once(PAUSE, finish));
            }
        }
    }

    /// Shows what a change by this many days does. False if there are no dates to change.
    pub fn try_nudge(&self, movers: Movers, days: i64) -> bool {
        let preview = movers.preview(&self.chart.borrow().plan, days);
        self.show_nudge(movers, days, preview)
    }

    fn show_nudge(&self, movers: Movers, days: i64, preview: Option<Preview>) -> bool {
        let Some(preview) = preview else {
            self.chart.borrow_mut().hold(None);
            self.explain(vec![if movers.count() > 1 {
                "None of these tasks has dates yet. Press D to set a due date.".into()
            } else {
                "This task has no dates yet. Press D to set a due date.".into()
            }]);
            return false;
        };
        let text = {
            let chart = self.chart.borrow();
            announce(&chart.plan, &preview, chart.today)
        };
        self.nudge.replace(Some(Nudge { movers, days, timer: None }));
        self.show_held(preview);
        self.say(&text);
        true
    }

    /// Draws a change that is not stored yet, with its dates beside the bar.
    fn show_held(&self, preview: Preview) {
        let task = preview.task;
        let lines = {
            let mut chart = self.chart.borrow_mut();
            let lines = chart.explained(&preview);
            let span = preview.change_of(task).and_then(|c| timeline::Span::of(&c.to));
            chart.hold(Some(preview));
            if let Some(days) = span.map(timeline::Span::days) {
                let width = chart.frame.view().0;
                let days = f64::from(days.start)..f64::from(days.end);
                let scale = chart.scale.reveal(days, width, 24.0);
                chart.set_scale(scale);
            }
            lines
        };
        let at = self.beside(task);
        self.marks.borrow_mut().note = Some((lines, at));
        self.place(None);
    }

    /// After the plan changed below it.
    pub fn renew_nudge(&self) {
        let preview = match self.nudge.borrow().as_ref() {
            Some(nudge) => nudge.movers.preview(&self.chart.borrow().plan, nudge.days),
            None => return,
        };
        if preview.is_none() {
            tracing::debug!("the task being moved is gone");
            self.cancel_nudge();
        }
        self.chart.borrow_mut().hold(preview);
    }

    /// Stores a change that only waits for another key. One that a popover still asks about is
    /// forgotten: nobody confirmed it.
    pub fn finish_nudge(&self) {
        if self.nudge_waits() {
            self.store_nudge();
        } else {
            self.cancel_nudge();
        }
    }

    /// True while another key can still add to a change.
    pub fn nudge_waits(&self) -> bool {
        self.nudge.borrow().as_ref().is_some_and(|nudge| nudge.timer.is_some())
    }

    /// Stores a change by key.
    pub fn store_nudge(&self) {
        let Some(mut nudge) = self.nudge.take() else { return };
        if let Some(timer) = nudge.timer.take() {
            timer.remove();
        }
        let note = self.marks.borrow_mut().note.take();
        let (preview, stopped) = {
            let chart = self.chart.borrow();
            let shown = chart.held().and_then(|shown| timeline::stop_text(&chart.plan, shown));
            (nudge.movers.preview(&chart.plan, nudge.days), shown)
        };
        match preview {
            Some(preview) => self.commit(preview, false),
            None => self.let_go(),
        }
        // The last keys did nothing, and the preview that said why is gone now.
        if let Some((reason, (_, at))) = stopped.zip(note) {
            self.explain_at(vec![reason], at);
        }
    }

    /// True if there was one.
    pub fn cancel_nudge(&self) -> bool {
        let Some(nudge) = self.nudge.take() else { return false };
        if let Some(timer) = nudge.timer {
            timer.remove();
        }
        self.marks.borrow_mut().note = None;
        self.let_go();
        true
    }

    /// Submits what a preview shows, and keeps showing it until the plan has it. Otherwise the
    /// bar would jump back for a moment.
    pub fn commit(&self, preview: Preview, announce_it: bool) {
        let (batch, done, text) = {
            let chart = self.chart.borrow();
            let batch = preview.batch(&chart.plan);
            let text = announce(&chart.plan, &preview, chart.today);
            (batch, done_text(&chart, &preview), text)
        };
        let Some(batch) = batch else {
            self.let_go();
            return;
        };
        if announce_it {
            self.say(&text);
        }
        let number = self.held.get() + 1;
        self.held.set(number);
        self.chart.borrow_mut().hold(Some(preview));
        self.canvas.redraw(&[Layer::Front]);
        let edits = self.context.edits.clone();
        let weak = self.this.clone();
        glib::spawn_future_local(async move {
            if edits.submit_and_wait(done, batch).await.is_some() {
                glib::timeout_future(LONGEST_HOLD).await;
            }
            if let Some(this) = weak.upgrade().filter(|this| this.held.get() == number) {
                this.let_go();
            }
        });
    }

    /// The plan has the change now, or never will.
    pub fn let_go(&self) {
        if self.chart.borrow().held().is_some() && self.nudge.borrow().is_none() {
            self.held.set(self.held.get() + 1);
            self.chart.borrow_mut().hold(None);
            self.canvas.redraw(&[Layer::Front]);
        }
    }

    /// Shows a message on the chart for a moment, and reads it out.
    pub fn explain(&self, lines: Vec<String>) {
        let at = {
            let pointer = self.marks.borrow().pointer;
            let cursor = self.context.selection.cursor().map(|task| self.beside(task));
            pointer.or(cursor).unwrap_or(Point { x: 24.0, y: 60.0 })
        };
        self.explain_at(lines, at);
    }

    fn explain_at(&self, lines: Vec<String>, at: Point) {
        self.say(&lines.join(". "));
        self.marks.borrow_mut().note = Some((lines, at));
        self.canvas.redraw(&[Layer::Front]);
        let hide = self.call(|this| {
            this.note_timer.take();
            this.marks.borrow_mut().note = None;
            this.canvas.redraw(&[Layer::Front]);
        });
        let old = self.note_timer.replace(Some(glib::timeout_add_local_once(NOTE, hide)));
        if let Some(old) = old {
            old.remove();
        }
    }

    /// Below the end of a bar, or beside the title of a task without one.
    fn beside(&self, task: TaskId) -> Point {
        let place = self.place_of(task);
        place.map_or(Point { x: 24.0, y: 60.0 }, |place| Point {
            x: f64::from(place.x() + place.width()) - 14.0,
            y: f64::from(place.y() + place.height()) - 12.0,
        })
    }

    /// Where a task is on the canvas: its bar if that is in view, or its row in the list.
    pub fn place_of(&self, task: TaskId) -> Option<gtk::gdk::Rectangle> {
        let chart = self.chart.borrow();
        if let Some(place) = self.row_at_cursor(task).and_then(|row| self.place_of_row(row)) {
            return Some(place);
        }
        let bar = chart.bar_of(task).map(rectangle);
        bar.or_else(|| self.place_of_row(chart.rows.rows_of(task).next()?))
    }

    /// The row that has the cursor, if it is about this task, which may be listed more than once.
    fn row_at_cursor(&self, task: TaskId) -> Option<usize> {
        let chart = self.chart.borrow();
        let cursor = self.marks.borrow().cursor.and_then(|id| chart.rows.position(id));
        cursor.filter(|at| chart.row(*at).and_then(timeline::Row::task) == Some(task))
    }

    /// Where a row is on the canvas: its bar if that is in view, or its place in the list.
    pub fn place_of_row(&self, row: usize) -> Option<gtk::gdk::Rectangle> {
        let chart = self.chart.borrow();
        if let Some(bar) = chart.bar_in(row) {
            return Some(rectangle(bar));
        }
        let (y, height) = (chart.row_y(row), chart.metrics.row_height);
        let visible = y >= chart.frame.header && y < chart.frame.height;
        let width = chart.frame.title_width() - 24.0;
        visible.then(|| rectangle(Rect { x: 24.0, y, width, height }))
    }

    /// Where a value of a task is: its column in the list, or else the end of the bar that a date
    /// is about, or the task itself.
    pub fn place_of_value(&self, task: TaskId, property: Property) -> Option<gtk::gdk::Rectangle> {
        let place = self.place_of(task)?;
        let chart = self.chart.borrow();
        let column = Column::showing(property).and_then(|wanted| {
            chart.frame.columns.iter().find(|(column, ..)| *column == wanted).copied()
        });
        if let Some((_, x, width)) = column {
            let row = self.row_at_cursor(task).or_else(|| chart.rows.rows_of(task).next())?;
            let (y, height) = (chart.row_y(row), chart.metrics.row_height);
            let visible = y >= chart.frame.header && y < chart.frame.height;
            return visible.then(|| rectangle(Rect { x, y, width, height }));
        }
        if property == Property::Due && chart.bar_of(task).is_some() {
            let end = place.x() + place.width() - 1;
            return Some(gtk::gdk::Rectangle::new(end, place.y(), 1, place.height()));
        }
        Some(place)
    }

    // ---- Other edits ----

    /// The selected tasks from top to bottom, or else the one under the cursor.
    fn subjects(&self) -> Vec<Task> {
        let mut ids = self.subject_ids();
        let chart = self.chart.borrow();
        ids.sort_by_cached_key(|id| chart.rows.rows_of(*id).next().unwrap_or(usize::MAX));
        ids.into_iter().filter_map(|id| chart.plan.task(id).cloned()).collect()
    }

    fn subject_ids(&self) -> Vec<TaskId> {
        let selection = &self.context.selection;
        let mut ids = selection.ids();
        if ids.is_empty() {
            ids.extend(selection.cursor());
        }
        ids
    }

    /// If at least one of the tasks is not done yet.
    pub fn can_complete(&self) -> bool {
        let (chart, catalog) = (self.chart.borrow(), self.context.data.catalog());
        let mut tasks = self.subject_ids().into_iter().filter_map(|id| chart.plan.task(id));
        tasks.any(|task| change::complete(std::slice::from_ref(task), &catalog).is_some())
    }

    pub fn delete_tasks(&self) {
        self.change(change::delete(&self.subjects()));
    }

    pub fn complete_tasks(&self) {
        self.change(change::complete(&self.subjects(), &self.context.data.catalog()));
    }

    fn change(&self, change: Option<change::Change>) {
        if let Some(change) = &change {
            self.say(&change.done);
        }
        change::submit(&self.context.edits, change);
    }

    /// Copies the columns of the list, whether they are shown or not.
    pub fn copy(&self, as_links: bool) {
        let tasks = self.subjects();
        let rows: Vec<Copied> = {
            let chart = self.chart.borrow();
            let day = |day: Option<Date>| {
                day.map(|day| format::short_date(day, chart.today)).unwrap_or_default()
            };
            let people = &chart.plan.catalog().contacts;
            let cells = |task: &Task| {
                let names = task.assignees.iter().filter_map(|id| people.get(id));
                let names: Vec<&str> = names.map(|person| person.name.as_str()).collect();
                let days = task.schedule.duration().map(timeline::duration);
                let (start, due) = (day(task.schedule.start()), day(task.schedule.due()));
                vec![names.join(", "), start, due, days.unwrap_or_default()]
            };
            let copied = |task: &Task| Copied {
                title: task.title.clone(),
                link: task.permalink.clone(),
                cells: cells(task),
            };
            tasks.iter().map(copied).collect()
        };
        if as_links {
            copy::put(&self.canvas, &copy::links(&rows), &copy::links_html(&rows));
        } else {
            let columns = Column::ALL.map(Column::title);
            let names: Vec<_> =
                std::iter::once("Title").chain(columns).map(str::to_owned).collect();
            copy::put(&self.canvas, &copy::table(&names, &rows), &copy::table_html(&names, &rows));
        }
    }
}

fn rectangle(Rect { x, y, width, height }: Rect) -> gtk::gdk::Rectangle {
    gtk::gdk::Rectangle::new(x as i32, y as i32, width.max(1.0) as i32, height as i32)
}

/// What the toast says: "Moved “Design review” to Mar 3 → Mar 7".
fn done_text(chart: &crate::chart::Chart, preview: &Preview) -> String {
    let title = |id| chart.plan.task(id).map_or("the task", |t| t.title.as_str());
    let name = title(preview.task);
    if let Some((other, _)) = preview.link.and_then(|link| link.target) {
        return format!("Linked “{name}” to “{}”", title(other));
    }
    if let Some(moved) = moved_text(preview) {
        return moved;
    }
    let Some(to) = preview.change_of(preview.task).map(|change| change.to) else {
        return format!("Changed “{name}”");
    };
    let day = |date: Option<Date>| {
        date.map_or_else(String::new, |date| format::short_date(date, chart.today))
    };
    match preview.change {
        Change::Start => format!("“{name}” starts {}", day(to.start())),
        Change::Due => format!("“{name}” is due {}", day(to.due())),
        Change::Chain => format!("Moved “{name}” and what is linked to it"),
        Change::Schedule => format!("Scheduled “{name}”: {}", dates(&to, chart.today)),
        Change::Move | Change::Link => {
            format!("Moved “{name}” to {}", dates(&to, chart.today))
        }
    }
}
