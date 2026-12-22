//! The rows as a screen reader meets them.
//!
//! The chart is one widget, so its rows are no widgets either. GTK lets any object stand in for
//! one: it needs a role, a name and a place, but no size request, style or drawing. There is one
//! for each row in view and one for the row with the cursor, below one for the list as a whole.
//! They are brought up to date when somebody asks for them, so a frame costs nothing extra
//! (`docs/adr/2026-12-21-rows-for-screen-readers.md`).

use std::cell::{Cell, RefCell};

use gtk::accessible::{Property, Relation, State};
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use timeline::{Item, Row, RowId, Side};

use crate::canvas::Canvas;
use crate::chart::Chart;
use crate::draw::Marks;
use crate::view::Gantt;

/// Rows that the cursor passed are kept for somebody who asks for them, but not all.
const MOST_UNASKED: usize = 100;

/// What is said about a row.
#[derive(Clone, Debug, PartialEq)]
pub struct Spoken {
    pub label: String,
    /// The tasks it is linked to.
    pub description: String,
    /// From 1 on.
    pub level: i32,
    /// Its number among the rows next to it on the same level, and how many they are.
    pub place: (i32, i32),
    /// `None` for folders, which cannot be selected.
    pub selected: Option<bool>,
    /// `None` if there is nothing below it.
    pub expanded: Option<bool>,
    /// On the canvas.
    pub bounds: (i32, i32, i32, i32),
}

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::SpokenRow)]
    pub struct SpokenRow {
        #[property(override_interface = gtk::Accessible, get, set, construct, builder(gtk::AccessibleRole::TreeItem))]
        accessible_role: Cell<gtk::AccessibleRole>,
        pub canvas: glib::WeakRef<Canvas>,
        /// `None` for the list of all rows.
        pub id: Cell<Option<RowId>>,
        pub said: RefCell<Option<Spoken>>,
        pub focused: Cell<bool>,
        /// `None` until it is asked for, and where screen readers are turned off.
        context: RefCell<Option<gtk::ATContext>>,
        gone: Cell<bool>,
    }

    impl Default for SpokenRow {
        fn default() -> Self {
            Self {
                accessible_role: Cell::new(gtk::AccessibleRole::TreeItem),
                canvas: glib::WeakRef::new(),
                id: Cell::default(),
                said: RefCell::default(),
                focused: Cell::default(),
                context: RefCell::default(),
                gone: Cell::default(),
            }
        }
    }

    impl std::fmt::Debug for SpokenRow {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("SpokenRow").field("said", &self.said).finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SpokenRow {
        const NAME: &'static str = "GanttSpokenRow";
        type Type = super::SpokenRow;
        type Interfaces = (gtk::Accessible,);
    }

    #[glib::derived_properties]
    impl ObjectImpl for SpokenRow {
        fn dispose(&self) {
            // The context says goodbye and needs this object for it.
            self.gone.set(true);
            drop(self.context.take());
        }
    }

    impl AccessibleImpl for SpokenRow {
        fn platform_state(&self, state: gtk::AccessiblePlatformState) -> bool {
            match state {
                gtk::AccessiblePlatformState::Focusable => self.id.get().is_some(),
                gtk::AccessiblePlatformState::Focused => self.focused.get(),
                _ => false,
            }
        }

        fn bounds(&self) -> Option<(i32, i32, i32, i32)> {
            if self.id.get().is_none() {
                let canvas = self.canvas.upgrade()?;
                return Some((0, 0, canvas.width(), canvas.height()));
            }
            self.said.borrow().as_ref().map(|said| said.bounds)
        }

        fn at_context(&self) -> Option<gtk::ATContext> {
            if let Some(context) = self.context.borrow().as_ref() {
                return Some(context.clone());
            }
            let display = self.canvas.upgrade().filter(|_| !self.gone.get())?.display();
            let context =
                gtk::ATContext::create(self.accessible_role.get(), &*self.obj(), &display);
            self.context.replace(context.clone());
            context
        }

        fn accessible_parent(&self) -> Option<gtk::Accessible> {
            let canvas = self.canvas.upgrade()?;
            let of_a_row = self.id.get().map(|_| canvas.list().clone().upcast());
            of_a_row.or_else(|| Some(canvas.upcast()))
        }

        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            let canvas = self.canvas.upgrade().filter(|_| self.id.get().is_none())?;
            canvas.first_row().map(Cast::upcast)
        }

        fn next_accessible_sibling(&self) -> Option<gtk::Accessible> {
            let canvas = self.canvas.upgrade()?;
            if self.id.get().is_some() {
                canvas.row_after(&self.obj()).map(Cast::upcast)
            } else {
                // The menus and forms that are open.
                canvas.first_child().map(Cast::upcast)
            }
        }
    }
}

glib::wrapper! {
    /// One row, or the list of them, without a widget.
    pub struct SpokenRow(ObjectSubclass<imp::SpokenRow>)
        @implements gtk::Accessible;
}

impl SpokenRow {
    fn new(canvas: &Canvas, id: RowId) -> Self {
        let this: Self = glib::Object::new();
        this.imp().canvas.set(Some(canvas));
        this.imp().id.set(Some(id));
        this
    }

    /// The list that all rows are in.
    pub fn list(canvas: &Canvas) -> Self {
        let role = gtk::AccessibleRole::Tree;
        let this: Self = glib::Object::builder().property("accessible-role", role).build();
        this.imp().canvas.set(Some(canvas));
        this.update_property(&[Property::Label("Tasks")]);
        this
    }

    fn id(&self) -> Option<RowId> {
        self.imp().id.get()
    }

    /// Passes on what is different from the last time.
    fn say(&self, new: Spoken) {
        let old = self.imp().said.replace(Some(new.clone()));
        let old = old.as_ref();
        if old == Some(&new) {
            return;
        }
        let mut properties = Vec::new();
        if old.is_none_or(|old| old.label != new.label) {
            properties.push(Property::Label(&new.label));
        }
        if old.is_none_or(|old| old.description != new.description) {
            properties.push(Property::Description(&new.description));
        }
        if old.is_none_or(|old| old.level != new.level) {
            properties.push(Property::Level(new.level));
        }
        if old.is_none_or(|old| old.place != new.place) {
            let (number, count) = new.place;
            self.update_relation(&[Relation::PosInSet(number), Relation::SetSize(count)]);
        }
        if !properties.is_empty() {
            self.update_property(&properties);
        }
        let mut states = Vec::new();
        if old.is_none_or(|old| old.selected != new.selected) {
            states.push(State::Selected(new.selected));
        }
        if old.is_none_or(|old| old.expanded != new.expanded) {
            states.push(State::Expanded(new.expanded));
        }
        if !states.is_empty() {
            self.update_state(&states);
        }
    }

    fn focus(&self, focused: bool) {
        if self.imp().focused.replace(focused) != focused {
            self.update_platform_state(gtk::AccessiblePlatformState::Focused);
        }
    }

    #[cfg(test)]
    pub fn said(&self) -> Option<Spoken> {
        self.imp().said.borrow().clone()
    }

    #[cfg(test)]
    pub fn has_focus(&self) -> bool {
        self.imp().focused.get()
    }
}

impl Gantt {
    /// Brings all rows up to date. Called when somebody asks for them.
    pub fn speak_rows(&self) {
        let (rows, cursor) = {
            // Asked in the middle of a change: what was said last has to do.
            let (Ok(chart), Ok(marks)) = (self.chart.try_borrow(), self.marks.try_borrow()) else {
                return;
            };
            let cursor = marks.cursor.and_then(|id| chart.rows.position(id));
            let mut wanted: Vec<usize> = chart.scene().rows.clone().collect();
            if let Err(at) = cursor.map_or(Ok(0), |cursor| wanted.binary_search(&cursor)) {
                wanted.extend(cursor);
                wanted[at..].rotate_right(1);
            }
            let places = places(chart.rows.as_slice(), &wanted);
            let rows = wanted.into_iter().zip(places).filter_map(|(at, place)| {
                let row = chart.row(at)?;
                Some((row.id, spoken(&chart, &marks, at, row, place)))
            });
            (rows.collect::<Vec<_>>(), marks.cursor)
        };
        let known = self.canvas.rows();
        let nodes = rows.iter().map(|(id, _)| {
            let node = known.iter().find(|node| node.id() == Some(*id)).cloned();
            node.unwrap_or_else(|| SpokenRow::new(&self.canvas, *id))
        });
        let nodes: Vec<SpokenRow> = nodes.collect();
        self.canvas.set_rows(nodes.clone());
        for (node, (_, said)) in nodes.iter().zip(rows) {
            node.say(said);
        }
        self.focus_row(cursor);
    }

    /// Tells which row has the cursor, and what is different about it. The others can wait until
    /// somebody asks.
    pub fn speak_cursor(&self) {
        self.canvas.outdated_rows();
        let (row, at) = {
            let (Ok(chart), Ok(marks)) = (self.chart.try_borrow(), self.marks.try_borrow()) else {
                return;
            };
            let at = marks.cursor.and_then(|id| chart.rows.position(id));
            let row = at.filter(|_| self.canvas.has_focus()).and_then(|at| {
                let row = chart.row(at)?;
                let place = places(chart.rows.as_slice(), &[at]).pop()?;
                Some((row.id, spoken(&chart, &marks, at, row, place)))
            });
            (row, at)
        };
        self.canvas.telling(|| {
            if let (Some((id, said)), Some(at)) = (&row, at) {
                let mut rows = self.canvas.rows();
                if !rows.iter().any(|node| node.id() == Some(*id)) {
                    if rows.len() >= MOST_UNASKED {
                        rows.retain(|node| node.imp().focused.get());
                    }
                    let chart = self.chart.borrow();
                    let before = |node: &SpokenRow| {
                        node.id().and_then(|id| chart.rows.position(id)).is_some_and(|row| row < at)
                    };
                    let place = rows.iter().take_while(|node| before(node)).count();
                    drop(chart);
                    rows.insert(place, SpokenRow::new(&self.canvas, *id));
                    self.canvas.set_rows(rows.clone());
                }
                if let Some(node) = rows.iter().find(|node| node.id() == Some(*id)) {
                    node.say(said.clone());
                }
            }
            self.focus_row(row.map(|(id, _)| id));
        });
    }

    fn focus_row(&self, cursor: Option<RowId>) {
        let cursor = cursor.filter(|_| self.canvas.has_focus());
        let rows = self.canvas.rows();
        // The one that loses the focus speaks first.
        rows.iter().filter(|node| node.id() != cursor).for_each(|node| node.focus(false));
        let node = rows.iter().find(|node| cursor.is_some() && node.id() == cursor);
        self.canvas.set_row_focused(node.is_some());
        if let Some(node) = node {
            node.focus(true);
            // In the same place of the log as announcements, which rows stand in for.
            let from = self.canvas.type_().name();
            tracing::trace!(target: "ui_kit::announce", from, "said to screen readers");
        }
    }
}

fn spoken(chart: &Chart, marks: &Marks, at: usize, row: &Row, place: (i32, i32)) -> Spoken {
    let (label, description) = match row.item {
        Item::Task(id) => (
            timeline::describe_task(&chart.plan, id, chart.today),
            timeline::describe_links(&chart.plan, id),
        ),
        Item::Folder(_) => {
            let title = chart.title(row.item);
            let dates = chart.span_of(row);
            let dates = dates.map(|(first, last)| {
                format!(", {}", ui_kit::format::date_span(first, last, chart.today))
            });
            (format!("{title}{}", dates.unwrap_or_default()), String::new())
        }
    };
    // What the pointer at the edge of the row tells everybody else.
    let away = chart.live().signpost(at).map(|signpost| match signpost.side {
        Side::Before => "Before the dates on screen, press G to go there",
        Side::After => "After the dates on screen, press G to go there",
    });
    let description = match (away, description.as_str()) {
        (None, _) => description,
        (Some(away), "") => away.to_owned(),
        (Some(away), links) => format!("{away}. {links}"),
    };
    let (y, height) = (chart.row_y(at), chart.metrics.row_height);
    Spoken {
        label,
        description,
        level: i32::from(row.depth) + 1,
        place,
        selected: row.task().map(|task| marks.selected.contains(&task)),
        expanded: row.expandable.then_some(!row.collapsed),
        bounds: (0, y as i32, chart.frame.width as i32, height as i32),
    }
}

/// For each of the `wanted` rows, its number among its siblings and how many they are.
fn places(rows: &[Row], wanted: &[usize]) -> Vec<(i32, i32)> {
    // The siblings of rows next to each other are mostly the same, so all are counted at once.
    let mut numbers = vec![0; rows.len()];
    // How many rows have the same one above them.
    let mut families: Vec<i32> = Vec::new();
    let mut family_of = vec![0; rows.len()];
    let mut open: Vec<usize> = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        let depth = usize::from(row.depth);
        open.truncate(depth + 1);
        while open.len() <= depth {
            open.push(families.len());
            families.push(0);
        }
        let family = open[depth];
        families[family] += 1;
        numbers[at] = families[family];
        family_of[at] = family;
    }
    wanted.iter().map(|at| (numbers[*at], families[family_of[*at]])).collect()
}
