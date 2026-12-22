//! Which rows and dates are on screen: scrolling, zoom, and going to a task.

use std::collections::HashSet;

use adw::prelude::*;
use model::TaskId;
use timeline::{Input, Item, Plan, RowId, Scale, day_number};

use crate::view::Gantt;

impl Gantt {
    /// The user scrolled.
    pub fn scrolled(&self) {
        if self.adjusting.get() {
            return;
        }
        self.stop_animation();
        {
            let mut chart = self.chart.borrow_mut();
            let per_day = chart.scale.pixels_per_day();
            let left = chart.origin + self.scroller.hadjustment().value() / per_day;
            chart.set_scale(Scale::new(per_day, left, 0.0));
            chart.set_scroll(self.scroller.vadjustment().value());
        }
        self.redraw();
        self.act(Input::Refresh);
        self.hover_row();
    }

    /// Puts the timeline where `scale` says, and tells the scroll bars.
    pub fn place(&self, scale: Option<Scale>) {
        {
            let mut chart = self.chart.borrow_mut();
            if let Some(scale) = scale {
                chart.set_scale(scale);
            }
            let days = chart.set_range();
            let (width, height) = chart.frame.view();
            let per_day = chart.scale.pixels_per_day();
            let left = (chart.scale.day_at(0.0) - chart.origin) * per_day;
            let (scroll, rows) = (chart.scroll, chart.content_height());
            let row = chart.metrics.row_height;
            let (split, header) = (chart.frame.split, chart.frame.header);
            drop(chart);

            self.adjusting.set(true);
            let across = (days.end - days.start) * per_day;
            self.scroller.hadjustment().configure(left, 0.0, across, 60.0, width * 0.9, width);
            self.scroller.vadjustment().configure(
                scroll,
                0.0,
                rows.max(height),
                row,
                height - row,
                height,
            );
            self.adjusting.set(false);
            self.scroller.hscrollbar().set_margin_start(split as i32);
            self.scroller.vscrollbar().set_margin_top(header as i32);
        }
        self.name_zoom();
        self.redraw();
    }

    pub fn name_zoom(&self) {
        let name = self.chart.borrow().scale.zoom().name();
        if self.zoom.label().as_deref() != Some(name) {
            self.zoom.set_label(name);
            self.zoom_action.set_state(&name.to_variant());
        }
    }

    pub fn stop_animation(&self) {
        self.goal.set(None);
        let running = self.animation.take();
        if let Some(animation) = running {
            animation.pause();
        }
    }

    /// Glides to other dates or another zoom. At once if animations are off.
    pub fn glide(&self, to: Scale, time: u32) {
        self.stop_animation();
        let from = self.chart.borrow().scale;
        let weak = self.this.clone();
        let target = adw::CallbackAnimationTarget::new(move |at| {
            if let Some(this) = weak.upgrade() {
                this.place(Some(between(from, to, at)));
                this.act(Input::Refresh);
            }
        });
        let animation = adw::TimedAnimation::builder()
            .widget(&self.canvas)
            .value_from(0.0)
            .value_to(1.0)
            .duration(time)
            .easing(adw::Easing::EaseOutCubic)
            .target(&target)
            .build();
        animation.connect_done({
            let done = self.call(|this| {
                this.goal.set(None);
                // Whether the bar of the row can be seen is part of what is said about it.
                this.speak_cursor();
            });
            move |_| done()
        });
        self.goal.set(Some(to));
        self.animation.replace(Some(animation.clone()));
        animation.play();
        self.save_layout();
    }

    /// Zooms and keeps the date at `x` of the timeline where it is.
    pub fn zoom_by(&self, factor: f64, x: f64) {
        self.stop_animation();
        let scale = self.chart.borrow().scale.zoom_by(factor, x);
        self.place(Some(scale));
        self.act(Input::Refresh);
        self.save_layout();
    }

    /// Zooms from a menu or a key: around the selected bar if it is in view, or the middle.
    pub fn zoom_to(&self, pixels_per_day: f64) {
        let (scale, x) = {
            let chart = self.chart.borrow();
            let bar = self.context.selection.cursor().and_then(|task| chart.bar_of(task));
            let middle = chart.frame.view().0 / 2.0;
            let x = bar.map_or(middle, |bar| bar.x + bar.width / 2.0 - chart.frame.split);
            (chart.scale, x)
        };
        self.glide(scale.zoom_to(pixels_per_day, x), 180);
    }

    pub fn zoom_step(&self, factor: f64) {
        let per_day = self.goal.get().unwrap_or(self.chart.borrow().scale).pixels_per_day();
        self.zoom_to(per_day * factor);
    }

    pub fn fit(&self) {
        let target = {
            let chart = self.chart.borrow();
            let Some(days) = chart.days() else { return };
            // The last bars need room for the titles beside them.
            let width = chart.frame.view().0;
            Scale::fit(days, width - (width / 5.0).min(180.0), 32.0)
        };
        self.glide(target, 220);
    }

    pub fn go_to_today(&self) {
        let target = {
            let chart = self.chart.borrow();
            let today = f64::from(day_number(chart.today)) + 0.5;
            chart.scale.center_on(today, chart.frame.view().0)
        };
        self.glide(target, 220);
        self.say("Today is in the middle of the timeline");
    }

    /// Goes to the bar of the row with the cursor, which may be a project.
    pub fn go_to_bar(&self) {
        if let Some(task) = self.context.selection.cursor() {
            self.show_row_of(task);
        }
        let Some(row) = self.cursor_row() else { return };
        self.chart.borrow_mut().reveal_row(row);
        self.place(None);
        self.show_bar(row);
    }

    /// Scrolls to other dates so that the bar of a row can be seen well: in the middle, or from
    /// its start if it is longer than the window.
    pub fn show_bar(&self, row: usize) {
        let (title, target) = {
            let chart = self.chart.borrow();
            let Some(row) = chart.row(row) else { return };
            let title = chart.title(row.item).to_owned();
            let target = row.span.map(|span| {
                let (days, width) = (span.days(), chart.frame.view().0);
                let (start, end) = (f64::from(days.start), f64::from(days.end));
                if (end - start) * chart.scale.pixels_per_day() > width {
                    chart.scale.reveal(start..end, width, 24.0)
                } else {
                    chart.scale.center_on(f64::midpoint(start, end), width)
                }
            });
            (title, target)
        };
        let Some(target) = target else {
            self.say(&format!("{title} has no dates"));
            return;
        };
        self.glide(target, 220);
        self.say(&format!("{title} is on screen"));
    }

    /// Scrolls as little as possible to show a task that was chosen elsewhere.
    pub fn show_task(&self, task: TaskId) {
        self.show_row_of(task);
        let mut chart = self.chart.borrow_mut();
        let span = chart.rows.rows_of(task).next().and_then(|at| chart.row(at)?.span);
        if let Some(span) = span {
            let days = span.days();
            let width = chart.frame.view().0;
            let margin = 24.0_f64.min(width / 8.0);
            let scale = chart.scale.reveal(days.start.into()..days.end.into(), width, margin);
            chart.set_scale(scale);
        }
    }

    /// Opens what contains the task and scrolls to its row.
    pub fn show_row_of(&self, task: TaskId) {
        let mut chart = self.chart.borrow_mut();
        if chart.rows.rows_of(task).next().is_none() {
            let above = above(&chart.plan, task);
            loop {
                let closed: Vec<RowId> = chart
                    .rows
                    .as_slice()
                    .iter()
                    .filter(|row| row.collapsed && above.contains(&row.item))
                    .map(|row| row.id)
                    .collect();
                let Some(scope) = self.context.data.scope().filter(|_| !closed.is_empty()) else {
                    return; // The filter hides it.
                };
                for id in closed {
                    chart.rows.set_collapsed(id, false);
                }
                let zone = self.context.data.clock().now().time_zone().clone();
                chart.refresh(scope, &self.context.options.get(), &zone);
                if chart.rows.rows_of(task).next().is_some() {
                    break;
                }
            }
        }
        // The row that has the cursor, if the task is listed more than once.
        let cursor = self.marks.borrow().cursor.and_then(|id| chart.rows.position(id));
        let row = cursor
            .filter(|at| chart.row(*at).and_then(|row| row.task()) == Some(task))
            .or_else(|| chart.rows.rows_of(task).next());
        if let Some(row) = row {
            chart.reveal_row(row);
        }
    }
}

/// Every task and folder above a task.
fn above(plan: &Plan, task: TaskId) -> HashSet<Item> {
    let mut found = HashSet::new();
    let mut open = vec![Item::Task(task)];
    while let Some(item) = open.pop() {
        let parents: Vec<Item> = match item {
            Item::Task(id) => plan.task(id).map_or_else(Vec::new, |task| {
                let parents = task.parents.iter().copied().map(Item::Task);
                parents.chain(task.folders.iter().copied().map(Item::Folder)).collect()
            }),
            Item::Folder(id) => plan.catalog().folders.get(&id).map_or_else(Vec::new, |folder| {
                folder.parents.iter().copied().map(Item::Folder).collect()
            }),
        };
        open.extend(parents.into_iter().filter(|parent| found.insert(*parent)));
    }
    found
}

/// A step of the way from one zoom to another. The date that both show at the same place stays
/// there all the time.
fn between(from: Scale, to: Scale, at: f64) -> Scale {
    let (a, b) = (from.pixels_per_day(), to.pixels_per_day());
    let (left, right) = (from.day_at(0.0), to.day_at(0.0));
    let per_day = a * (b / a).powf(at);
    let way =
        if (a - b).abs() < a * 1e-6 { at } else { (1.0 / a - 1.0 / per_day) / (1.0 / a - 1.0 / b) };
    Scale::new(per_day, left + (right - left) * way, 0.0)
}
