//! From a preview to an edit. What a change does is worked out in `timeline`.

use std::time::Duration;

use gtk::glib;
use model::{Edit, EditBatch, TaskId};
use timeline::{Change, Command, Point, Preview, announce, dates, nudge, tooltip};
use ui_kit::format::count;

use crate::canvas::Layer;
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

/// A change by key that can still grow.
#[derive(Debug)]
pub struct Nudge {
    task: TaskId,
    kind: Kind,
    days: i64,
    /// Waits for the next key. `None` while a popover asks for the number of days.
    timer: Option<glib::SourceId>,
}

impl Nudge {
    fn preview(&self, plan: &timeline::Plan) -> Option<Preview> {
        let command = match self.kind {
            Kind::Move => Command::Move(self.days),
            Kind::Due => Command::Due(self.days),
            Kind::Chain => Command::Chain(self.days),
        };
        nudge(plan, self.task, command)
    }
}

impl Gantt {
    /// Moves the task at the cursor by working days, a little more with each key.
    pub fn nudge_by(&self, kind: Kind, days: i64) {
        let Some(task) = self.context.selection.cursor() else { return };
        let same = self.nudge.borrow().as_ref().is_some_and(|n| (n.task, n.kind) == (task, kind));
        if !same {
            self.finish_nudge();
        }
        let before = self.nudge.take();
        let total = before.map_or(0, |nudge| {
            if let Some(timer) = nudge.timer {
                timer.remove();
            }
            nudge.days
        }) + days;
        if self.try_nudge(task, kind, total) {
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

    /// Shows what a change by this many days does. False if the task has no dates to change.
    pub fn try_nudge(&self, task: TaskId, kind: Kind, days: i64) -> bool {
        let nudge = Nudge { task, kind, days, timer: None };
        let (preview, text) = {
            let chart = self.chart.borrow();
            let preview = nudge.preview(&chart.plan);
            let text = preview.as_ref().map(|p| announce(&chart.plan, p, chart.today));
            (preview, text)
        };
        let Some(preview) = preview else {
            self.chart.borrow_mut().hold(None);
            self.explain(vec!["This task has no dates yet. Press D to set a due date.".into()]);
            return false;
        };
        self.nudge.replace(Some(nudge));
        self.show_held(preview);
        self.say(&text.unwrap_or_default());
        true
    }

    /// Draws a change that is not stored yet, with its dates beside the bar.
    fn show_held(&self, preview: Preview) {
        let task = preview.task;
        let lines = {
            let mut chart = self.chart.borrow_mut();
            let lines = tooltip(&chart.plan, &preview, chart.today);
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
        let task = self.nudge.borrow().as_ref().map(|nudge| nudge.task);
        let Some(task) = task else { return };
        let preview = {
            let chart = self.chart.borrow();
            self.nudge.borrow().as_ref().and_then(|nudge| nudge.preview(&chart.plan))
        };
        if preview.is_none() {
            tracing::debug!(?task, "the task being moved is gone");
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
        self.marks.borrow_mut().note = None;
        let preview = nudge.preview(&self.chart.borrow().plan);
        match preview {
            Some(preview) => self.commit(preview, false),
            None => self.let_go(),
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
        self.say(&lines.join(". "));
        let at = {
            let pointer = self.marks.borrow().pointer;
            let cursor = self.context.selection.cursor().map(|task| self.beside(task));
            pointer.or(cursor).unwrap_or(Point { x: 24.0, y: 60.0 })
        };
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
        let bar = chart.bar_of(task).map(|bar| (bar.x, bar.y, bar.width, bar.height));
        let place = bar.or_else(|| {
            let row = chart.rows.rows_of(task).next()?;
            let (y, height) = (chart.row_y(row), chart.metrics.row_height);
            let visible = y >= chart.frame.header && y < chart.frame.height;
            visible.then_some((24.0, y, chart.frame.title_width() - 24.0, height))
        });
        let (x, y, width, height) = place?;
        Some(gtk::gdk::Rectangle::new(x as i32, y as i32, width.max(1.0) as i32, height as i32))
    }

    // ---- Other edits ----

    pub fn delete_tasks(&self) {
        let ids = self.context.selection.ids();
        let titles: Vec<String> = {
            let chart = self.chart.borrow();
            let tasks = ids.iter().filter_map(|id| chart.plan.task(*id));
            tasks.map(|task| task.title.clone()).collect()
        };
        let (what, label) = match titles.as_slice() {
            [] => return,
            [title] => (format!("“{title}”"), format!("Delete “{title}”")),
            more => (count(more.len(), "task"), format!("Delete {}", count(more.len(), "task"))),
        };
        let edits = ids.into_iter().map(Edit::DeleteTask).collect();
        let done = format!("Moved {what} to the recycle bin");
        self.say(&done);
        self.context.edits.submit(done, EditBatch { label, edits });
    }
}

/// What the toast says: "Moved “Design review” to Mar 3 → Mar 7".
fn done_text(chart: &crate::chart::Chart, preview: &Preview) -> String {
    let title = |id| chart.plan.task(id).map_or("the task", |t| t.title.as_str());
    let name = title(preview.task);
    if let Some((other, _)) = preview.link.and_then(|link| link.target) {
        return format!("Linked “{name}” to “{}”", title(other));
    }
    let Some(to) = preview.change_of(preview.task).map(|change| change.to) else {
        return format!("Changed “{name}”");
    };
    let day = |date: Option<jiff::civil::Date>| {
        date.map_or_else(String::new, |date| ui_kit::format::short_date(date, chart.today))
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
