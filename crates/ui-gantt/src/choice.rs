//! What the user chose: the selection, open and closed rows, and the saved layout.

use std::collections::BTreeSet;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use model::{Filter, TaskId};
use timeline::{Collapsed, Folds, Item, RowId};

use crate::canvas::Layer;
use crate::chart::{Column, Layout};
use crate::view::{Gantt, Stale, column_action};

/// What a saved view keeps of the chart. The dates in view are not part of it: a plan is worked
/// on for months.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Arrangement {
    #[serde(flatten)]
    layout: Layout,
    #[serde(flatten)]
    rows: SavedFolds,
    /// Rows that were closed while a filter was on, which opens all at first.
    #[serde(skip_serializing_if = "Option::is_none")]
    filtered: Option<Filtered>,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SavedFolds {
    all_collapsed: bool,
    /// Rows that differ from `all_collapsed`, by their [`RowId`].
    other_rows: BTreeSet<u64>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Filtered {
    filter: Filter,
    #[serde(flatten)]
    rows: SavedFolds,
}

impl From<Folds> for SavedFolds {
    fn from(folds: Folds) -> Self {
        let other_rows = folds.except.into_iter().map(|row| row.0).collect();
        Self { all_collapsed: folds.all_collapsed, other_rows }
    }
}

impl From<SavedFolds> for Folds {
    fn from(saved: SavedFolds) -> Self {
        let except = saved.other_rows.into_iter().map(RowId).collect();
        Self { all_collapsed: saved.all_collapsed, except }
    }
}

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
            let saved = reply.await;
            // A saved view that was opened meanwhile is the newer choice.
            let Some(this) = weak.upgrade().filter(|this| !this.layout_known.replace(true)) else {
                return;
            };
            let Ok(Some(saved)) = saved else { return };
            match serde_json::from_str::<Layout>(&saved) {
                Ok(layout) => this.apply_layout(layout),
                Err(error) => tracing::warn!(%error, "the saved Gantt layout is ignored"),
            }
        });
    }

    /// How the chart looks now. Rounded, so that the same look is the same after it was stored.
    pub fn arranged(&self) -> Arrangement {
        let chart = self.chart.borrow();
        let per_day = self.goal.get().unwrap_or(chart.scale).pixels_per_day();
        let layout = Layout {
            split: chart.layout.split.map(f64::round),
            pixels_per_day: (per_day * 1e4).round() / 1e4,
            ..chart.layout.clone()
        };
        let Collapsed { usual, filtered } = chart.rows.collapsed();
        let filtered = filtered.map(|(filter, folds)| Filtered { filter, rows: folds.into() });
        Arrangement { layout, rows: usual.into(), filtered }
    }

    pub fn arrange_as(&self, arrangement: Arrangement) {
        let Arrangement { layout, rows, filtered } = arrangement;
        self.layout_known.set(true);
        self.finish_nudge();
        self.stop_animation();
        self.apply_layout(layout);
        let filtered = filtered.map(|filtered| (filtered.filter, filtered.rows.into()));
        let collapsed = Collapsed { usual: rows.into(), filtered };
        self.chart.borrow_mut().rows.restore_collapsed(collapsed);
        self.outdated(Stale::Rows);
        self.save_layout();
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
