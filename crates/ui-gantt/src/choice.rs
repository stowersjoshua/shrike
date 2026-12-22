//! What the user chose: the selection, open and closed rows, and the saved layout.

use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use model::TaskId;
use timeline::Item;

use crate::canvas::Layer;
use crate::chart::{Column, Layout};
use crate::view::{Gantt, column_action};

/// Where the layout is kept on this computer.
pub const SAVED: &str = "gantt/layout";

impl Gantt {
    pub fn selection_changed(&self) {
        self.finish_nudge();
        self.mark_selection();
        if self.choosing.get() {
            return;
        }
        self.marks.borrow_mut().range_from = None;
        let task = self.context.selection.cursor();
        if self.visible.get() && self.opened.get() && self.chart.borrow().frame.width > 0.0 {
            if let Some(task) = task {
                self.stop_animation();
                self.show_task(task);
                self.mark_selection();
                self.place(None);
            }
        } else {
            self.reveal.set(task);
        }
    }

    /// Takes over the shared selection.
    pub fn mark_selection(&self) {
        let selection = &self.context.selection;
        let mut marks = self.marks.borrow_mut();
        let chart = self.chart.borrow();
        marks.selected = selection.ids().into_iter().collect();
        marks.link = marks.link.filter(|link| chart.plan.link(*link).is_some());
        let row = marks.cursor.and_then(|id| chart.rows.position(id)).and_then(|at| chart.row(at));
        let task = selection.cursor();
        match (task, row.map(|row| row.item)) {
            // Folders cannot be selected, so nothing contradicts a cursor on one.
            (None, Some(Item::Folder(_))) => {}
            (Some(task), Some(Item::Task(here))) if here == task => {}
            (Some(task), _) => {
                let at = chart.rows.rows_of(task).next();
                marks.cursor = at.and_then(|at| chart.row(at)).map(|row| row.id);
            }
            (None, _) => marks.cursor = None,
        }
        drop((marks, chart));
        self.canvas.redraw(&[Layer::Tint, Layer::Front]);
        self.speak_cursor();
    }

    /// Changes the shared selection without scrolling to it.
    pub fn choose(&self, ids: Vec<TaskId>, cursor: Option<TaskId>) {
        self.choosing.set(true);
        self.context.selection.set(ids, cursor);
        self.choosing.set(false);
        self.mark_selection();
    }

    /// Opens or closes what is below a row. The row itself stays where it is.
    pub fn fold(&self, row: usize, collapsed: bool) {
        {
            let mut chart = self.chart.borrow_mut();
            let Some(found) = chart.row(row).copied().filter(|r| r.expandable) else { return };
            chart.rows.set_collapsed(found.id, collapsed);
        }
        self.refresh();
    }

    pub fn fold_all(&self, collapsed: bool) {
        {
            let mut chart = self.chart.borrow_mut();
            if collapsed {
                chart.rows.collapse_all();
            } else {
                chart.rows.expand_all();
            }
        }
        self.refresh();
    }

    pub fn set_critical(&self, on: bool) {
        if self.critical.is_active() != on {
            self.critical.set_active(on); // Comes back here.
            return;
        }
        if self.chart.borrow().layout.critical != on {
            self.chart.borrow_mut().set_critical(on);
            self.canvas.redraw(&[Layer::Plan, Layer::Front]);
            self.save_layout();
            let count = self.chart.borrow().critical().map(|path| path.tasks().count());
            self.say(&match count {
                Some(1) => "1 task is on the critical path".to_owned(),
                Some(count) => format!("{count} tasks are on the critical path"),
                None => "The critical path is hidden".to_owned(),
            });
        }
    }

    pub fn toggle_critical(&self) {
        self.set_critical(!self.critical.is_active());
    }

    pub fn change_layout(&self, change: impl FnOnce(&mut Layout)) {
        {
            let mut chart = self.chart.borrow_mut();
            let mut layout = chart.layout.clone();
            change(&mut layout);
            chart.set_layout(layout);
        }
        self.place(None);
        self.save_layout();
    }

    pub fn set_split(&self, split: f64) {
        self.chart.borrow_mut().set_split(split);
        self.place(None);
        self.save_layout();
    }

    pub fn load_layout(&self) {
        let reply = self.context.data.backend().load_local(SAVED.into());
        let weak = self.this.clone();
        glib::spawn_future_local(async move {
            let Ok(Some(saved)) = reply.await else { return };
            let Some(this) = weak.upgrade() else { return };
            match serde_json::from_str::<Layout>(&saved) {
                Ok(layout) => this.apply_layout(layout),
                Err(error) => tracing::warn!(%error, "the saved Gantt layout is ignored"),
            }
        });
    }

    pub fn apply_layout(&self, layout: Layout) {
        let critical = layout.critical;
        {
            let mut chart = self.chart.borrow_mut();
            let middle = chart.frame.view().0 / 2.0;
            let scale = chart.scale.zoom_to(layout.pixels_per_day, middle);
            chart.set_layout(layout.clone());
            chart.set_scale(scale);
        }
        for (column, on) in Column::ALL.into_iter().zip(layout.columns) {
            let action = self.actions.lookup_action(&column_action(column));
            if let Some(action) = action.and_downcast::<gio::SimpleAction>() {
                action.set_state(&on.to_variant());
            }
        }
        self.critical.set_active(critical);
        self.place(None);
    }

    /// Soon, because zooming and dragging the split change it many times a second.
    pub fn save_layout(&self) {
        if self.save_timer.borrow().is_some() {
            return;
        }
        let save = self.call(|this| {
            this.save_timer.take();
            let layout = {
                let mut chart = this.chart.borrow_mut();
                chart.layout.pixels_per_day = chart.scale.pixels_per_day();
                chart.layout.clone()
            };
            let Ok(text) = serde_json::to_string(&layout) else { return };
            let reply = this.context.data.backend().save_local(SAVED.into(), text);
            glib::spawn_future_local(async move {
                if let Err(error) = reply.await {
                    tracing::warn!(%error, "could not save the Gantt layout");
                }
            });
        });
        let id = glib::timeout_add_local_once(Duration::from_millis(600), save);
        self.save_timer.replace(Some(id));
    }
}
