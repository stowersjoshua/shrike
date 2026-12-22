//! Follows the data: what a load, a colleague or a filter changes, and what to show instead.

use adw::prelude::*;
use model::{Filter, TaskId, TaskPatch};
use timeline::{Input, Plan, Scale};
use ui_kit::{Load, Position, add_way_out, empty_state};

use crate::view::{Gantt, Stale};

impl Gantt {
    pub fn outdated(&self, stale: Stale) {
        self.stale.set(self.stale.get().max(stale));
        if self.visible.get() {
            self.update();
        }
    }

    pub fn update(&self) {
        match self.stale.take() {
            Stale::No => return,
            Stale::Rows => {}
            Stale::Plan => {
                let data = &self.context.data;
                let plan = Plan::new((*data.tasks()).clone(), data.catalog());
                self.chart.borrow_mut().plan = plan;
                self.let_go();
            }
        }
        self.refresh();
    }

    /// Takes over what a colleague, a sync or the user changed. Nothing on screen moves for it.
    pub fn patch(&self, ids: &[TaskId]) {
        let set = self.context.data.tasks();
        let mut present = Vec::new();
        let mut absent = Vec::new();
        for id in ids {
            match self.context.data.task(*id) {
                Some(task) => present.push(task),
                None => absent.push(*id),
            }
        }
        let touched = |id: &TaskId| ids.binary_search(id).is_ok();
        let links = set
            .links
            .iter()
            .filter(|link| touched(&link.predecessor) || touched(&link.successor))
            .copied()
            .collect();
        let patch = TaskPatch { generation: set.generation, present, absent, links };
        self.chart.borrow_mut().plan.apply(patch);
        let arrived = self.chart.borrow().held().is_some_and(|held| ids.contains(&held.task));
        if arrived {
            self.let_go();
        }
        self.refresh();
    }

    /// Lists the rows again.
    pub fn refresh(&self) {
        let Some(scope) = self.context.data.scope() else { return };
        let settings = self.context.options.get();
        let zone = self.context.data.clock().now().time_zone().clone();
        self.chart.borrow_mut().refresh(scope, &settings, &zone);
        self.renew_nudge();
        self.settle();
        // What was below the pointer may be somewhere else now.
        self.act(Input::Refresh);
        self.hover_row();
    }

    /// Shows the chart, or why there is none, and finds the place to start.
    pub fn settle(&self) {
        self.show_page();
        if self.chart.borrow().frame.width < 1.0 {
            return;
        }
        let ready = self.context.data.load() == Load::Ready;
        if ready && !self.opened.replace(true) {
            let mut chart = self.chart.borrow_mut();
            let opening = chart.opening();
            chart.set_scale(opening);
            chart.set_scroll(0.0);
            drop(chart);
            if let Some(position) = self.restore.take() {
                self.go_to(position);
            } else {
                self.reveal.set(self.context.selection.cursor());
            }
        }
        self.mark_selection();
        if ready && let Some(task) = self.reveal.take() {
            self.show_task(task);
        }
        self.place(None);
    }

    pub fn go_to(&self, position: Position) {
        let mut chart = self.chart.borrow_mut();
        let per_day = chart.scale.pixels_per_day();
        chart.set_scale(Scale::new(per_day, position.x, 0.0));
        chart.set_scroll(position.y);
        chart.clamp_scroll();
    }

    pub fn show_page(&self) {
        let rows = self.chart.borrow().rows.len();
        let data = &self.context.data;
        let page = match data.load() {
            Load::Failed(error) if rows == 0 => {
                let page = empty_state("dialog-error-symbolic", "Could not load the tasks", &error);
                let data = data.clone();
                add_way_out(&page, "Try again", move || data.reload());
                page
            }
            Load::Ready if rows == 0 => self.empty_page(),
            _ => {
                self.root.set_visible_child_name("chart");
                return;
            }
        };
        self.message.set_child(Some(&page));
        self.root.set_visible_child_name("message");
    }

    pub fn empty_page(&self) -> adw::StatusPage {
        let options = self.context.options.clone();
        let settings = options.get();
        if self.context.data.tasks().tasks.is_empty() {
            let text = "New tasks appear here, with a bar as soon as they have dates.";
            let page = empty_state("view-gantt-symbolic", "No tasks yet", text);
            let run = self.call(|this| this.context.navigate.new_task(ui_kit::Draft::default()));
            add_way_out(&page, "New task", run);
            page
        } else if settings.filter != Filter::default() {
            let text = "There are tasks here, but the filter hides all of them.";
            let page = empty_state("edit-find-symbolic", "Nothing matches the filter", text);
            add_way_out(&page, "Clear filter", move || {
                options.update(|settings| settings.filter = Filter::default());
            });
            page
        } else {
            let text = "Completed tasks are hidden.";
            let page = empty_state("view-gantt-symbolic", "Everything is done", text);
            add_way_out(&page, "Show completed tasks", move || {
                options.update(|settings| settings.show_completed = true);
            });
            page
        }
    }
}
