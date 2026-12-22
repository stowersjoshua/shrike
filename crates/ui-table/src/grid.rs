//! Shows the lines that fit on screen, and only those.
//!
//! `GtkColumnView` keeps about 200 rows alive whatever the window's size. With nine columns of
//! 5,000 tasks, that made opening a folder take 160 ms and each letter of a filter 120 ms. Here
//! there is one widget for each row on screen, and scrolling hands them on to other lines.

mod access;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::rc::{Rc, Weak};

use gtk::graphene::Rect;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{accessible, gdk, glib};
use ui_kit::paint::TextCache;

use crate::columns::Layout;
use crate::content::Content;
use crate::header::Header;
use crate::lines::{Heights, Lines};
use crate::row::{Focus, Row, Zone};

/// Free space below the last line, so that a message on top of the view does not cover it.
const BELOW: i32 = 56;

/// Height of the sideways scroll bar under the pointer, as `style.css` has it. GTK lays it over the
/// content, where it would take the clicks for the lowest row.
const SCROLL_BAR: i32 = 14;

/// Answers what to show and handles the pointer.
pub trait Source {
    fn content(&self, line: usize) -> Content;
    /// `scale` is the size of the text, 1.0 for the usual one.
    fn layout(&self, width: i32, scale: f64) -> Layout;
    fn tooltip(&self, line: usize, zone: Zone) -> Option<String>;
    fn pressed(&self, press: Press);
    /// The grid got or lost the keyboard focus.
    fn focused(&self, on: bool);
}

/// A press of a mouse button.
#[derive(Clone, Copy, Debug)]
pub struct Press {
    /// `None` below the last line.
    pub line: Option<usize>,
    pub zone: Zone,
    /// 2 for a double click.
    pub count: i32,
    pub button: u32,
    pub state: gdk::ModifierType,
    pub x: i32,
    pub y: i32,
}

/// A widget on top of a cell, such as an entry.
#[derive(Clone, Debug)]
struct Editor {
    widget: gtk::Widget,
    line: usize,
    column: usize,
}

mod imp {
    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::Grid)]
    pub struct Grid {
        #[property(get, set = Self::set_hadjustment, nullable, override_interface = gtk::Scrollable)]
        hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(get, set, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        vscroll_policy: Cell<gtk::ScrollablePolicy>,
        handlers: RefCell<[Option<(gtk::Adjustment, glib::SignalHandlerId)>; 2]>,
        /// True while the adjustments are being set here, which must not start another round.
        adjusting: Cell<bool>,

        pub source: RefCell<Option<Weak<dyn Source>>>,
        pub lines: RefCell<Rc<Lines>>,
        pub layout: RefCell<Rc<Layout>>,
        layout_width: Cell<i32>,
        font: Cell<u32>,
        pub heights: Cell<Heights>,
        /// What the user's density asks for. Large text can make rows taller.
        pub row_height: Cell<i32>,
        pub my_work: Cell<bool>,
        pub texts: Rc<TextCache>,
        pub header: RefCell<Option<Header>>,
        rows: RefCell<BTreeMap<usize, Row>>,
        spare: RefCell<Vec<Row>>,
        /// The row that was made last.
        last: RefCell<Option<Row>>,
        floating: RefCell<Option<Row>>,
        /// The heading in the floating row, and where that row is.
        floating_at: Cell<Option<(usize, i32)>>,
        editor: RefCell<Option<Editor>>,
        /// What the rows say may be out of date.
        stale: Cell<bool>,
        layout_stale: Cell<bool>,
        /// Where to scroll as soon as the size is known.
        wanted: Cell<Option<f64>>,
        reveal: Cell<Option<usize>>,
        pub cursor: Cell<Option<(usize, Focus)>>,
        pointer: Cell<Option<(f64, f64)>>,
        /// The keyboard was used last. GTK's own flag is no help here: it goes off after a few
        /// seconds, and only a move to another widget turns it on.
        pub by_key: Cell<bool>,
    }

    impl Default for Grid {
        fn default() -> Self {
            Self {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                handlers: RefCell::default(),
                adjusting: Cell::default(),
                source: RefCell::default(),
                lines: RefCell::default(),
                layout: RefCell::default(),
                layout_width: Cell::new(-1),
                font: Cell::default(),
                heights: Cell::default(),
                row_height: Cell::default(),
                my_work: Cell::default(),
                texts: Rc::default(),
                header: RefCell::default(),
                rows: RefCell::default(),
                spare: RefCell::default(),
                last: RefCell::default(),
                floating: RefCell::default(),
                floating_at: Cell::default(),
                editor: RefCell::default(),
                stale: Cell::default(),
                layout_stale: Cell::default(),
                wanted: Cell::default(),
                reveal: Cell::default(),
                cursor: Cell::default(),
                pointer: Cell::default(),
                by_key: Cell::default(),
            }
        }
    }

    impl fmt::Debug for Grid {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Grid").field("rows", &self.rows.borrow().len()).finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Grid {
        const NAME: &'static str = "UiTableGrid";
        type Type = super::Grid;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("table-grid");
            class.set_accessible_role(gtk::AccessibleRole::TreeGrid);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Grid {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().connect_input();
        }

        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl ScrollableImpl for Grid {}

    impl WidgetImpl for Grid {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            // Changes with the font and its size, which also asks for a new allocation.
            let font = self.obj().pango_context().serial();
            let new_font = self.font.replace(font) != font;
            if new_font {
                self.texts.clear();
                self.stale.set(true);
            }
            if self.layout_stale.replace(false) || new_font || self.layout_width.get() != width {
                self.layout_width.set(width);
                self.arrange(width);
            }
            let page = self.page_of(width, height);
            self.adjust(width, page);
            self.place(width, page);
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let grid = self.obj();
            let top = self.top() as f32;
            let width = grid.width() as f32;
            snapshot.push_clip(&Rect::new(0.0, top, width, self.page() as f32));
            for row in self.rows.borrow().values() {
                grid.snapshot_child(row, snapshot);
            }
            let editor = self.editor.borrow().clone();
            if let Some(editor) = editor {
                grid.snapshot_child(&editor.widget, snapshot);
            }
            if let Some(row) = &*self.floating.borrow()
                && self.floating_at.get().is_some()
            {
                grid.snapshot_child(row, snapshot);
            }
            snapshot.pop();
            if let Some(header) = &*self.header.borrow() {
                grid.snapshot_child(header, snapshot);
            }
        }

        fn query_tooltip(&self, x: i32, y: i32, _: bool, tooltip: &gtk::Tooltip) -> bool {
            let Some((line, zone)) = self.hit(x, y) else { return false };
            let text = self.source().and_then(|source| source.tooltip(line, zone));
            let Some(text) = text else { return false };
            tooltip.set_text(Some(&text));
            // Another cell gets a tooltip of its own.
            tooltip.set_tip_area(&self.obj().cell_area(line, zone));
            true
        }
    }

    impl Grid {
        pub fn source(&self) -> Option<Rc<dyn Source>> {
            self.source.borrow().as_ref()?.upgrade()
        }

        fn set_hadjustment(&self, new: Option<gtk::Adjustment>) {
            self.connect(0, new.as_ref());
            self.hadjustment.replace(new);
        }

        fn set_vadjustment(&self, new: Option<gtk::Adjustment>) {
            self.connect(1, new.as_ref());
            self.vadjustment.replace(new);
        }

        fn connect(&self, which: usize, new: Option<&gtk::Adjustment>) {
            let weak = self.obj().downgrade();
            let handler = new.map(|adjustment| {
                let id = adjustment.connect_value_changed(move |_| {
                    if let Some(grid) = weak.upgrade()
                        && !grid.imp().adjusting.get()
                    {
                        grid.queue_allocate();
                    }
                });
                (adjustment.clone(), id)
            });
            if let Some(slot) = self.handlers.borrow_mut().get_mut(which)
                && let Some((old, id)) = std::mem::replace(slot, handler)
            {
                old.disconnect(id);
            }
            self.obj().queue_allocate();
        }

        /// Height of the header.
        pub fn top(&self) -> i32 {
            if self.header.borrow().is_some() { self.heights.get().row.max(30) } else { 0 }
        }

        /// Height of the part that scrolls, between the header and the sideways scroll bar.
        pub fn page(&self) -> i32 {
            self.page_of(self.obj().width(), self.obj().height())
        }

        fn page_of(&self, width: i32, height: i32) -> i32 {
            let bar = if self.layout.borrow().right > width { SCROLL_BAR } else { 0 };
            (height - self.top() - bar).max(0)
        }

        /// How far it is scrolled, in whole pixels, or text would be blurred.
        pub fn scrolled(&self) -> (i32, i32) {
            let value = |adjustment: &RefCell<Option<gtk::Adjustment>>| {
                adjustment.borrow().as_ref().map_or(0, |a| a.value().round() as i32)
            };
            (value(&self.hadjustment), value(&self.vadjustment))
        }

        /// The size or the columns changed.
        fn arrange(&self, width: i32) {
            let text = self.obj().create_pango_layout(Some("Ag")).pixel_size().1;
            let row = self.row_height.get().max(text + 8);
            self.heights.set(if self.my_work.get() {
                Heights { row: row + 4, heading: row + 14 }
            } else {
                Heights { row, heading: row }
            });
            if let Some(source) = self.source() {
                self.layout.replace(Rc::new(source.layout(width, self.obj().text_scale())));
            }
        }

        fn adjust(&self, width: i32, page: i32) {
            let heights = self.heights.get();
            let full = self.lines.borrow().height(heights);
            // Without the space below if all fits, or there would be something to scroll.
            let full = if full <= page { full } else { full + BELOW };
            let (_, y) = self.scrolled();
            let mut y = self.wanted.take().unwrap_or(f64::from(y));
            if let Some(line) = self.reveal.take() {
                y = f64::from(self.revealing(line, y.round() as i32, page));
            }
            self.adjusting.set(true);
            let configure = |adjustment: &RefCell<Option<gtk::Adjustment>>, value, upper, page| {
                let adjustment = adjustment.borrow().clone();
                if let Some(adjustment) = adjustment {
                    let (upper, page) = (f64::from(upper), f64::from(page));
                    let value = f64::min(value, upper - page).max(0.0);
                    adjustment.configure(value, 0.0, upper, 40.0, page * 0.9, page);
                }
            };
            // A fraction is kept, or a slow glide would stand still.
            let old = self.vadjustment.borrow().as_ref().map_or(0.0, |a| a.value());
            let y = if (old - y).abs() < 1.0 { old } else { y };
            configure(&self.vadjustment, y, full.max(page), page);
            let wide = self.layout.borrow().right.max(width);
            let x = self.hadjustment.borrow().as_ref().map_or(0.0, |a| a.value());
            configure(&self.hadjustment, x, wide, width);
            self.adjusting.set(false);
        }

        /// Where to scroll so that a line is visible, moving as little as possible.
        fn revealing(&self, line: usize, y: i32, page: i32) -> i32 {
            let lines = self.lines.borrow();
            let heights = self.heights.get();
            let top = lines.top(line, heights);
            let bottom = top + lines.line_height(line, heights);
            let covered = match lines.heading_above(line) {
                Some(heading) if heading != line => heights.heading,
                _ => 0,
            };
            if top - covered < y {
                top - covered
            } else if bottom > y + page {
                bottom - page
            } else {
                y
            }
        }

        /// Hands the rows to the lines on screen.
        fn place(&self, width: i32, page: i32) {
            let grid = self.obj();
            let Some(source) = self.source() else { return };
            let lines = self.lines.borrow().clone();
            let layout = self.layout.borrow().clone();
            let heights = self.heights.get();
            let (x, y) = self.scrolled();
            let top = self.top();
            let shown = lines.at(y, heights)..lines.len().min(lines.at(y + page - 1, heights) + 1);

            let mut old = self.rows.take();
            let mut rows = BTreeMap::new();
            let stale = self.stale.replace(false);
            let mut missing = Vec::new();
            for line in shown.clone() {
                match old.remove(&line) {
                    Some(row) if !stale => {
                        rows.insert(line, row);
                    }
                    Some(row) => {
                        row.set_layout(&layout, x);
                        row.set(source.content(line));
                        rows.insert(line, row);
                    }
                    None => missing.push(line),
                }
            }
            let mut free: Vec<Row> = old.into_values().collect();
            free.append(&mut self.spare.borrow_mut());
            for line in missing {
                let row = free.pop().unwrap_or_else(|| {
                    let row = Row::new(self.texts.clone(), self.my_work.get());
                    // From top to bottom, for whoever reads the tree of widgets.
                    row.insert_after(&*grid, self.last.borrow().as_ref());
                    self.last.replace(Some(row.clone()));
                    row
                });
                row.set_child_visible(true);
                row.set_layout(&layout, x);
                row.set(source.content(line));
                rows.insert(line, row);
            }
            for row in &free {
                row.set_child_visible(false);
                row.set_hover(None);
                row.set_focus(None);
            }
            for (line, row) in &rows {
                row.set_layout(&layout, x);
                let at = top + lines.top(*line, heights) - y;
                let tall = lines.line_height(*line, heights);
                row.size_allocate(&gtk::Allocation::new(0, at, width, tall), -1);
            }
            self.spare.replace(free);
            self.rows.replace(rows);

            self.place_floating(&lines, shown.start, (width, x, y));
            if let Some(header) = &*self.header.borrow() {
                header.set_layout(&layout, x);
                header.size_allocate(&gtk::Allocation::new(0, 0, width, top), -1);
            }
            self.place_editor();
            self.show_cursor();
            self.show_hover();
        }

        /// The heading of the rows on top stays in sight until the next one pushes it away.
        fn place_floating(&self, lines: &Lines, first: usize, (width, x, y): (i32, i32, i32)) {
            let heights = self.heights.get();
            let heading = lines.heading_above(first).filter(|h| lines.top(*h, heights) < y);
            let place = heading.map(|heading| {
                let next = lines.heading_after(heading).map(|next| lines.top(next, heights) - y);
                (heading, next.map_or(0, |next| (next - heights.heading).min(0)))
            });
            self.floating_at.set(place);
            let mut floating = self.floating.borrow_mut();
            let Some((heading, at)) = place else {
                if let Some(row) = &*floating {
                    row.set_child_visible(false);
                }
                return;
            };
            let row = floating.get_or_insert_with(|| {
                let row = Row::new(self.texts.clone(), self.my_work.get());
                row.set_floating();
                row.insert_before(&*self.obj(), self.header.borrow().as_ref());
                row
            });
            row.set_child_visible(true);
            row.set_layout(&self.layout.borrow(), x);
            if let Some(source) = self.source() {
                row.set(source.content(heading));
            }
            let place = gtk::Allocation::new(0, self.top() + at, width, heights.heading);
            row.size_allocate(&place, -1);
        }

        fn place_editor(&self) {
            let editor = self.editor.borrow().clone();
            let Some(Editor { widget, line, column }) = editor else { return };
            let area = self.obj().cell_area(line, Zone::Cell(column));
            let wide = widget.measure(gtk::Orientation::Horizontal, -1).0;
            let (_, tall, ..) = widget.measure(gtk::Orientation::Vertical, -1);
            // Around the row, so that the letters stay where they were.
            let height = area.height().max(tall) - 1;
            let room = (self.obj().width() - area.x()).max(wide);
            let width = area.width().max(wide).min(room);
            let y = area.y() + (area.height() - 1 - height) / 2;
            widget.size_allocate(&gtk::Allocation::new(area.x(), y, width, height), -1);
        }

        pub fn show_cursor(&self) {
            let visible = self.obj().has_focus() && self.by_key.get();
            let cursor = self.cursor.get();
            for (line, row) in &*self.rows.borrow() {
                let here = cursor.filter(|(at, _)| at == line).map(|(_, focus)| focus);
                row.set_focus(here.filter(|_| visible));
                if here.is_some() {
                    let row: &gtk::Accessible = row.upcast_ref();
                    let relation = accessible::Relation::ActiveDescendant(row);
                    self.obj().update_relation(&[relation]);
                }
            }
        }

        fn show_hover(&self) {
            let hit = self.pointer.get().and_then(|(x, y)| self.hit(x as i32, y as i32));
            let floating = self.floating_at.get().map(|(line, _)| line);
            for (line, row) in &*self.rows.borrow() {
                row.set_hover(hit.filter(|(at, _)| at == line).map(|(_, zone)| zone));
            }
            if let Some(row) = &*self.floating.borrow() {
                let here = hit.filter(|(at, _)| Some(*at) == floating);
                row.set_hover(here.map(|(_, zone)| zone));
            }
        }

        /// The line and what of it is at a point.
        pub fn hit(&self, x: i32, y: i32) -> Option<(usize, Zone)> {
            let y = y - self.top();
            if !(0..self.page()).contains(&y) {
                return None;
            }
            if let Some((heading, at)) = self.floating_at.get()
                && y < at + self.heights.get().heading
            {
                return Some((heading, Zone::Cell(0)));
            }
            let line = self.lines.borrow().at(y + self.scrolled().1, self.heights.get());
            Some((line, self.rows.borrow().get(&line)?.zone(x)))
        }

        pub fn set_pointer(&self, pointer: Option<(f64, f64)>) {
            self.pointer.set(pointer);
            self.show_hover();
        }

        pub fn set_lines(&self, lines: Rc<Lines>, wanted: Option<f64>) {
            let count = i32::try_from(lines.len()).unwrap_or(i32::MAX);
            self.obj().update_relation(&[accessible::Relation::RowCount(count)]);
            self.lines.replace(lines);
            if wanted.is_some() {
                self.wanted.set(wanted);
            }
            self.refresh(false);
        }

        pub fn refresh(&self, columns: bool) {
            self.stale.set(true);
            if columns {
                self.layout_stale.set(true);
            }
            self.obj().queue_allocate();
        }

        pub fn reveal(&self, line: usize) {
            self.reveal.set(Some(line));
            self.obj().queue_allocate();
        }

        pub fn want(&self, y: f64) {
            self.wanted.set(Some(y));
            self.obj().queue_allocate();
        }

        pub(super) fn editor(&self) -> &RefCell<Option<Editor>> {
            &self.editor
        }

        pub fn row(&self, line: usize) -> Option<Row> {
            self.rows.borrow().get(&line).cloned()
        }
    }
}

glib::wrapper! {
    pub struct Grid(ObjectSubclass<imp::Grid>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}
