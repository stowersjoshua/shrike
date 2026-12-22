//! The headings and cells of a board, and how they scroll.
//!
//! Without lanes every column scrolls by itself. With lanes all of them scroll together, below
//! headings that stay in place.

mod scroll;

use std::collections::HashMap;
use std::rc::Rc;

use gtk::glib;
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use model::query::{Key, Label};
use model::{Catalog, Property, StatusGroup, Task, TaskId};
use ui_kit::{SIDEWAYS_BAR, describe, format, slim_sideways_bar};

use crate::cell::{Cell, Item, Shared};
use crate::heading::{ColumnHeading, LaneHeading, Strip};
use crate::memory::{Memory, Part};
use crate::plan::Plan;

/// Between the edge of a column and its cards.
const PAD: i32 = 8;
/// Between columns.
const SPACE: i32 = 10;

/// With lanes, the cards scroll below the sideways scroll bar. This ends their view above it, but
/// only while there is a bar.
fn keep_bar_free(sideways: &gtk::ScrolledWindow) {
    let weak = sideways.downgrade();
    sideways.hadjustment().connect_changed(move |along| {
        let Some(view) = weak.upgrade().and_then(|sideways| sideways.child()) else { return };
        let margin = if along.upper() > along.page_size() { SIDEWAYS_BAR } else { 0 };
        if view.margin_bottom() != margin {
            // Not now, because this is told in the middle of a layout.
            glib::idle_add_local_once(move || view.set_margin_bottom(margin));
        }
    });
}

/// Which widgets there are. While this stays the same, cards are updated in place.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub by: Property,
    pub lanes_by: Option<Property>,
    /// With whether it is collapsed.
    pub columns: Vec<(Label, bool)>,
    pub lanes: Vec<(Option<Label>, bool)>,
}

impl Shape {
    pub fn new(plan: &Plan, memory: &Memory) -> Self {
        let collapsed = |part, by, label: &Label| memory.is_collapsed(part, by, &label.key);
        Self {
            by: plan.by,
            lanes_by: plan.lanes_by,
            columns: plan
                .columns
                .iter()
                .map(|c| (c.label.clone(), collapsed(Part::Column, plan.by, &c.label)))
                .collect(),
            lanes: plan
                .lanes
                .iter()
                .map(|lane| {
                    let label = lane.label.clone();
                    let closed = label.as_ref().zip(plan.lanes_by);
                    let closed = closed.is_some_and(|(l, by)| collapsed(Part::Lane, by, l));
                    (label, closed)
                })
                .collect(),
        }
    }
}

/// What the buttons on a page do.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Add(Key),
    Toggle(Part, Key),
}

#[derive(Debug)]
enum Head {
    Open(ColumnHeading),
    Collapsed(Strip),
}

impl Head {
    fn set_count(&self, count: usize) {
        match self {
            Self::Open(heading) => heading.set_count(count),
            Self::Collapsed(strip) => strip.set_count(count),
        }
    }
}

#[derive(Debug)]
struct Column {
    key: Key,
    head: Head,
    /// Tells how far the column reaches to the left and right.
    extent: gtk::Widget,
}

#[derive(Debug)]
struct Lane {
    key: Option<Key>,
    heading: Option<LaneHeading>,
    root: gtk::Box,
    /// One per column; `None` where the column or the lane is collapsed.
    cells: Vec<Option<Cell>>,
    /// What lights up when something can be dropped, one per column.
    frames: Vec<gtk::Widget>,
}

#[derive(Debug)]
pub struct Page {
    pub shape: Shape,
    pub root: gtk::Widget,
    /// Scrolls the columns.
    sideways: gtk::ScrolledWindow,
    columns: Vec<Column>,
    lanes: Vec<Lane>,
}

/// A place on the board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub column: usize,
    pub lane: usize,
}

/// The same place by what it stands for, which stays true while columns and lanes come and go. A
/// task can have a card in several of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spot {
    pub column: Key,
    /// `None` without lanes.
    pub lane: Option<Key>,
}

/// How far everything is scrolled.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scrolled {
    pub x: f64,
    /// With lanes there is one value, without a key.
    pub y: HashMap<Option<Key>, f64>,
}

impl Page {
    pub fn new(
        shape: Shape,
        shared: &Rc<Shared>,
        catalog: &Catalog,
        press: impl Fn(Press) + Clone + 'static,
    ) -> Self {
        let sideways = gtk::ScrolledWindow::builder().vexpand(true).hexpand(true).build();
        slim_sideways_bar(&sideways);
        let head = |label: &Label, collapsed: bool| {
            let key = label.key.clone();
            let toggle = {
                let (press, key) = (press.clone(), key.clone());
                move |_: &gtk::Button| press(Press::Toggle(Part::Column, key.clone()))
            };
            if collapsed {
                let strip = Strip::new(label, catalog, shape.lanes_by.is_some());
                strip.root.connect_clicked(toggle);
                return Head::Collapsed(strip);
            }
            let heading = ColumnHeading::new(label, catalog);
            heading.collapse.connect_clicked(toggle);
            let press = press.clone();
            heading.add.connect_clicked(move |_| press(Press::Add(key.clone())));
            Head::Open(heading)
        };
        let row = || {
            gtk::Box::builder()
                .spacing(SPACE)
                .margin_start(12)
                .margin_end(12)
                .css_classes(["board-row"])
                .build()
        };
        let mut columns = Vec::new();
        let mut lanes = Vec::new();
        let root: gtk::Widget = if shape.lanes_by.is_none() {
            sideways.set_vscrollbar_policy(gtk::PolicyType::Never);
            let row = row();
            row.set_margin_top(10);
            row.set_margin_bottom(SIDEWAYS_BAR);
            let (mut cells, mut frames) = (Vec::new(), Vec::new());
            for (label, collapsed) in &shape.columns {
                let head = head(label, *collapsed);
                let (frame, cell) = match &head {
                    Head::Collapsed(strip) => (strip.root.clone().upcast::<gtk::Widget>(), None),
                    Head::Open(heading) => {
                        let upright = gtk::ScrolledWindow::builder()
                            .hscrollbar_policy(gtk::PolicyType::Never)
                            .vexpand(true)
                            // The keyboard focus would stop here without showing it.
                            .can_focus(false)
                            .build();
                        let spot = Spot { column: label.key.clone(), lane: None };
                        let cell = Cell::new(shared, spot, &sideways, &upright);
                        pad(&cell);
                        upright.set_child(Some(&cell));
                        let frame = gtk::Box::builder()
                            .orientation(gtk::Orientation::Vertical)
                            .css_classes(["board-column"])
                            .accessible_role(gtk::AccessibleRole::Group)
                            .build();
                        frame.append(&heading.root);
                        frame.append(&upright);
                        (frame.upcast(), Some(cell))
                    }
                };
                row.append(&frame);
                columns.push(Column { key: label.key.clone(), head, extent: frame.clone() });
                cells.push(cell);
                frames.push(frame);
            }
            sideways.set_child(Some(&row));
            lanes.push(Lane { key: None, heading: None, root: row, cells, frames });
            sideways.clone().upcast()
        } else {
            let heads = row();
            heads.set_margin_top(10);
            for (label, collapsed) in &shape.columns {
                let head = head(label, *collapsed);
                let extent: gtk::Widget = match &head {
                    Head::Open(heading) => heading.root.clone().upcast(),
                    Head::Collapsed(strip) => {
                        strip.root.set_valign(gtk::Align::Center);
                        strip.root.clone().upcast()
                    }
                };
                if !collapsed {
                    extent.set_size_request(shared.measurer.metrics().card_width + 2 * PAD, -1);
                    // The cells below do not grow with the window either.
                    extent.set_hexpand(false);
                }
                heads.append(&extent);
                columns.push(Column { key: label.key.clone(), head, extent });
            }
            let above = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::External)
                .vscrollbar_policy(gtk::PolicyType::Never)
                .hadjustment(&sideways.hadjustment())
                .child(&heads)
                .css_classes(["board-heads"])
                .build();
            let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
            for (label, closed) in &shape.lanes {
                let block = gtk::Box::new(gtk::Orientation::Vertical, 0);
                let heading = label.as_ref().map(|label| {
                    let along = sideways.hadjustment();
                    let heading = LaneHeading::new(label, !closed, catalog, &along);
                    let (press, key) = (press.clone(), label.key.clone());
                    heading.toggle.connect_clicked(move |_| {
                        press(Press::Toggle(Part::Lane, key.clone()));
                    });
                    block.append(&heading.root);
                    heading
                });
                let row = row();
                row.set_margin_bottom(6);
                let (mut cells, mut frames) = (Vec::new(), Vec::new());
                let key = label.as_ref().map(|label| label.key.clone());
                for ((label, collapsed), column) in shape.columns.iter().zip(&columns) {
                    let frame = gtk::Box::builder()
                        .css_classes(["board-column"])
                        .accessible_role(gtk::AccessibleRole::Group)
                        .build();
                    if *closed || *collapsed {
                        cells.push(None);
                    } else {
                        let spot = Spot { column: label.key.clone(), lane: key.clone() };
                        let cell = Cell::new(shared, spot, &sideways, &sideways);
                        pad(&cell);
                        cell.set_margin_top(PAD);
                        frame.append(&cell);
                        cells.push(Some(cell));
                    }
                    if *collapsed {
                        frame.add_css_class("collapsed");
                        frame.set_hexpand(false);
                        let group = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
                        group.add_widget(&frame);
                        group.add_widget(&column.extent);
                    }
                    row.append(&frame);
                    frames.push(frame.upcast());
                }
                if *closed {
                    row.set_visible(false);
                }
                block.append(&row);
                body.append(&block);
                lanes.push(Lane { key, heading, root: block, cells, frames });
            }
            sideways.set_child(Some(&body));
            keep_bar_free(&sideways);
            let all = gtk::Box::new(gtk::Orientation::Vertical, 0);
            all.append(&above);
            all.append(&sideways);
            all.upcast()
        };
        // Focusable children of scrolled windows would steal the arrow keys from the board.
        sideways.set_focusable(false);
        Self { shape, root, sideways, columns, lanes }
    }

    /// Shows the cards of the plan, which must have this page's [`Shape`]. What is in view stays
    /// where it is, even if cards above it come or go.
    pub fn update(&self, plan: &Plan, tasks: &[Task], shared: &Shared, cx: &model::query::Context) {
        let held = self.hold();
        for (column, planned) in self.columns.iter().zip(&plan.columns) {
            column.head.set_count(planned.count);
            let tasks = format::count(planned.count, "task");
            if let Head::Open(_) = column.head {
                describe::set_label(&column.extent, &format!("{}, {tasks}", planned.label.title));
            }
        }
        for (lane, planned) in self.lanes.iter().zip(&plan.lanes) {
            if let Some(heading) = &lane.heading {
                heading.set_count(planned.count);
            }
            for (at, (cell, indices)) in lane.cells.iter().zip(&planned.cells).enumerate() {
                let Some(cell) = cell else { continue };
                let item = |index: &usize| {
                    let task = &tasks[*index];
                    let title = shared.measurer.estimate(cell, task.id, &task.title);
                    let details = shared.source.has_details(task, cx);
                    Item { id: task.id, title: title.height, exact: title.exact, details }
                };
                cell.set_items(indices.iter().map(item).collect());
                cell.refresh();
                if let Some(label) = &planned.label {
                    let column = &plan.columns[at].label.title;
                    let tasks = format::count(indices.len(), "task");
                    let name = format!("{}, {column}, {tasks}", label.title);
                    describe::set_label(&lane.frames[at], &name);
                }
                cell.set_hint(match &self.columns[at].key {
                    // A board that hides completed tasks would otherwise look as if it lost them.
                    Key::Status(id)
                        if plan.lanes_by.is_none() && hides(cx.catalog.status_group(*id), plan) =>
                    {
                        "Finished tasks are hidden here"
                    }
                    _ => "",
                });
            }
        }
        self.release(&held);
    }

    /// Changes what is known about the size of cards, without moving what is in view.
    pub fn resize(&self, change: impl Fn(&mut Item)) {
        let held = self.hold();
        for cell in self.cells() {
            let mut items = cell.items();
            items.iter_mut().for_each(&change);
            cell.set_items(items);
        }
        self.release(&held);
    }

    /// Whether it has a size yet, which scrolling needs.
    pub fn is_laid_out(&self) -> bool {
        self.sideways.hadjustment().page_size() > 0.0
    }

    pub fn cells(&self) -> impl Iterator<Item = &Cell> {
        self.lanes.iter().flat_map(|lane| lane.cells.iter().flatten())
    }

    pub fn cell(&self, place: Place) -> Option<&Cell> {
        self.lanes.get(place.lane)?.cells.get(place.column)?.as_ref()
    }

    pub fn column_key(&self, column: usize) -> Option<&Key> {
        self.columns.get(column).map(|column| &column.key)
    }

    pub fn column_of(&self, key: &Key) -> Option<usize> {
        self.columns.iter().position(|column| column.key == *key)
    }

    pub fn lane_key(&self, lane: usize) -> Option<&Key> {
        self.lanes.get(lane)?.key.as_ref()
    }

    pub fn spot(&self, place: Place) -> Option<Spot> {
        let column = self.column_key(place.column)?.clone();
        Some(Spot { column, lane: self.lane_key(place.lane).cloned() })
    }

    pub fn columns_len(&self) -> usize {
        self.columns.len()
    }

    pub fn lanes_len(&self) -> usize {
        self.lanes.len()
    }

    /// The + of a column, to hide it where a task cannot be made.
    pub fn show_add(&self, column: usize, visible: bool) {
        if let Some(Column { head: Head::Open(heading), .. }) = self.columns.get(column) {
            heading.add.set_visible(visible);
        }
    }

    /// Finds a card: the one in `spot`, or else one in the same column, or else any.
    pub fn find(&self, id: TaskId, spot: Option<&Spot>) -> Option<(Place, usize)> {
        let (mut near, mut first) = (None, None);
        for (lane, row) in self.lanes.iter().enumerate() {
            for (at, cell) in row.cells.iter().enumerate() {
                let Some(index) = cell.as_ref().and_then(|cell| cell.find(id)) else { continue };
                let found = (Place { column: at, lane }, index);
                let Some(spot) = spot else { return Some(found) };
                if spot.column == self.columns[at].key {
                    if spot.lane == row.key {
                        return Some(found);
                    }
                    near = near.or(Some(found));
                }
                first = first.or(Some(found));
            }
        }
        near.or(first)
    }

    // Geometry

    /// The place at a point in the coordinates of `root`, and the height inside its cell.
    /// `x` may be in the gap next to a column and `y` above or below the lanes.
    pub fn place_at(&self, root: &gtk::Widget, x: f64, y: f64) -> Option<(Place, f32)> {
        let area = self.root.compute_bounds(root)?;
        if !area.contains_point(&Point::new(x as f32, y as f32)) {
            return None;
        }
        let half = SPACE as f32 / 2.0;
        let column = self.columns.iter().position(|column| {
            column
                .extent
                .compute_bounds(root)
                .is_some_and(|b| x as f32 >= b.x() - half && (x as f32) < b.x() + b.width() + half)
        })?;
        let ends = |lane: &Lane| {
            lane.root.compute_bounds(root).is_some_and(|b| (y as f32) < b.y() + b.height())
        };
        let lane = self.lanes.iter().position(ends).unwrap_or(self.lanes.len().checked_sub(1)?);
        let place = Place { column, lane };
        let inside = self.cell(place).and_then(|cell| {
            root.compute_point(cell, &Point::new(x as f32, y as f32)).map(|point| point.y())
        });
        Some((place, inside.unwrap_or(0.0)))
    }

    /// Where a card is in the coordinates of `root`, even if it is scrolled out of view.
    pub fn card_bounds(&self, root: &gtk::Widget, place: Place, index: usize) -> Option<Rect> {
        let cell = self.cell(place)?;
        let rect = cell.rect(index)?;
        let origin = cell.compute_point(root, &Point::zero())?;
        Some(rect.offset_r(origin.x(), origin.y()))
    }

    pub fn frame(&self, place: Place) -> Option<&gtk::Widget> {
        self.lanes.get(place.lane)?.frames.get(place.column)
    }

    /// Shows that the keyboard focus is in this place, or nowhere.
    pub fn mark_focus(&self, place: Option<Place>) {
        for (lane, row) in self.lanes.iter().enumerate() {
            for (column, frame) in row.frames.iter().enumerate() {
                if place == Some(Place { column, lane }) {
                    frame.add_css_class("cursor");
                } else {
                    frame.remove_css_class("cursor");
                }
            }
        }
    }
}

fn pad(cell: &Cell) {
    cell.set_margin_start(PAD);
    cell.set_margin_end(PAD);
    cell.set_margin_bottom(PAD);
}

fn hides(group: StatusGroup, plan: &Plan) -> bool {
    !plan.completed && matches!(group, StatusGroup::Completed | StatusGroup::Canceled)
}
