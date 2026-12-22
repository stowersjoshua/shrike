//! One line of the table, drawn by hand.
//!
//! A widget per cell would be more usual. But laying out text is what makes scrolling slow, and
//! here each text is laid out once and kept, whichever row shows it.

mod pen;

use std::cell::{Cell as Slot, RefCell};
use std::rc::Rc;

use gtk::gdk::RGBA;
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{accessible, glib, gsk};
use model::{Contact, SyncState};
use ui_kit::paint::{self, TextCache, TextStyle};
use ui_kit::{Avatars, Palette, color, describe};

use crate::columns::{GUTTER, INDENT, Layout};
use pen::Pen;
pub use pen::line_color;

use crate::content::{Cell, Content, Kind, Tone, part_kind};

/// Between the edge of a cell and its text.
pub const PAD: i32 = 8;
/// Side of the box at the start of a row.
const BOX: f32 = 13.0;
/// Where the box starts, from the start of the row.
const BOX_X: i32 = 9;

/// What is at a point of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Selects the row, or completes the task in My Work.
    Box,
    /// Opens and closes what is below.
    Arrow,
    Cell(usize),
    /// Outside of all columns.
    Blank,
}

/// Where the keyboard is. Drawn only while it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Line,
    Cell(usize),
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Row {
        pub content: RefCell<Content>,
        pub layout: RefCell<Rc<Layout>>,
        /// How far the columns after the title are scrolled sideways.
        pub scroll: Slot<i32>,
        pub hover: Slot<Option<Zone>>,
        pub focus: Slot<Option<Focus>>,
        /// My Work: round boxes, and headings in colors that say how urgent it is.
        pub my_work: Slot<bool>,
        /// Stays on top while its rows scroll by, so nothing may shine through.
        pub floating: Slot<bool>,
        pub texts: RefCell<Rc<TextCache>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Row {
        const NAME: &'static str = "UiTableRow";
        type Type = super::Row;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("table-row");
            class.set_accessible_role(gtk::AccessibleRole::Row);
        }
    }

    impl ObjectImpl for Row {}

    impl WidgetImpl for Row {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            // The grid decides.
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let row = self.obj();
            let palette = Palette::current();
            let content = self.content.borrow();
            let layout = self.layout.borrow();
            let texts = self.texts.borrow();
            let pen = Pen {
                snapshot,
                row: &row,
                texts: &texts,
                palette: &palette,
                height: row.height() as f32,
                hover: self.hover.get(),
            };
            let (left, right) = (layout.left as f32, layout.right.min(row.width()) as f32);
            let all = Rect::new(left, 0.0, right - left, pen.height);
            if self.floating.get() {
                snapshot.append_color(&palette.view_bg, &all);
            }
            match &content.kind {
                Kind::Nothing => return,
                Kind::Task { quiet, recurring, .. } => {
                    if content.selected {
                        snapshot.append_color(&palette.selected, &all);
                    } else if pen.hover.is_some() {
                        snapshot.append_color(&palette.hover, &all);
                    }
                    pen.task(&content, &layout, self.scroll.get(), *quiet, *recurring);
                    if self.my_work.get() {
                        pen.round_box(&layout);
                    } else {
                        pen.select_box(&layout, content.selected);
                    }
                }
                Kind::Heading { color, count, tone } => {
                    pen.heading(&content, &layout, *color, *count, *tone, self.my_work.get());
                }
                Kind::Add { draft } => pen.add(&content, &layout, *draft),
            }
            let last = Rect::new(left, pen.height - 1.0, right - left, 1.0);
            snapshot.append_color(&line_color(&palette), &last);
            if let Some(focus) = self.focus.get() {
                let ring = match focus {
                    Focus::Line => Some((layout.left, layout.right.min(row.width()) - layout.left)),
                    Focus::Cell(cell) => layout.span(cell, self.scroll.get()),
                };
                if let Some((x, width)) = ring {
                    let rect = inside(x, width, pen.height, 1.0);
                    paint::outline(snapshot, rect, 5.0, 2.0, palette.accent);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Row(ObjectSubclass<imp::Row>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Row {
    pub fn new(texts: Rc<TextCache>, my_work: bool) -> Self {
        let this: Self = glib::Object::builder()
            // The grid handles the pointer for all rows.
            .property("can-target", false)
            .build();
        this.imp().texts.replace(texts);
        this.imp().my_work.set(my_work);
        let weak = this.downgrade();
        describe::set_parts(&this, move || {
            weak.upgrade().map(|row| row.parts()).unwrap_or_default()
        });
        this
    }

    pub fn set_floating(&self) {
        self.imp().floating.set(true);
    }

    pub fn set(&self, content: Content) {
        if *self.imp().content.borrow() == content {
            return;
        }
        let label = match &content.kind {
            Kind::Heading { count, .. } => format!("{}, {count}", content.title),
            _ => content.title.clone(),
        };
        describe::set_label(self, &label);
        let layout = self.imp().layout.borrow().clone();
        let values: Vec<_> = content
            .cells
            .iter()
            .zip(&layout.places)
            .filter(|(cell, _)| **cell != Cell::Empty)
            .map(|(cell, place)| format!("{} {}", place.name, cell.plain()))
            .collect();
        self.update_property(&[
            accessible::Property::Description(&values.join(", ")),
            accessible::Property::Level(i32::try_from(content.depth + 1).unwrap_or(1)),
        ]);
        self.update_state(&[
            accessible::State::Selected(Some(content.selected)),
            accessible::State::Expanded(content.open),
        ]);
        self.imp().content.replace(content);
        self.queue_draw();
    }

    pub fn set_layout(&self, layout: &Rc<Layout>, scroll: i32) {
        let imp = self.imp();
        let same = *imp.layout.borrow() == *layout;
        if imp.scroll.replace(scroll) != scroll || !same {
            imp.layout.replace(layout.clone());
            self.queue_draw();
        }
    }

    pub fn set_hover(&self, hover: Option<Zone>) {
        if self.imp().hover.replace(hover) != hover {
            self.queue_draw();
        }
    }

    pub fn set_focus(&self, focus: Option<Focus>) {
        if self.imp().focus.replace(focus) != focus {
            self.queue_draw();
        }
    }

    pub fn content(&self) -> std::cell::Ref<'_, Content> {
        self.imp().content.borrow()
    }

    pub fn zone(&self, x: i32) -> Zone {
        let imp = self.imp();
        let (content, layout) = (imp.content.borrow(), imp.layout.borrow());
        let is_task = matches!(content.kind, Kind::Task { .. });
        if !is_task {
            return Zone::Cell(0);
        }
        if x < layout.left || x >= layout.right {
            return Zone::Blank;
        }
        if x < layout.left + GUTTER {
            return Zone::Box;
        }
        match layout.column_at(x, imp.scroll.get()) {
            Some(0) if content.open.is_some() => {
                let arrow = title_start(&content, &layout) - layout.slot;
                if (arrow - 2..arrow + layout.slot).contains(&x) {
                    Zone::Arrow
                } else {
                    Zone::Cell(0)
                }
            }
            Some(column) => Zone::Cell(column),
            None => Zone::Blank,
        }
    }

    /// Whether a cell shows less than there is.
    pub fn is_cut_off(&self, column: usize) -> bool {
        let imp = self.imp();
        let (content, layout) = (imp.content.borrow(), imp.layout.borrow());
        let Some((x, width)) = layout.span(column, 0) else { return false };
        let texts = imp.texts.borrow();
        let wide = |text: &str| texts.line(self, text, -1, TextStyle::Body).pixel_size().0;
        if column == 0 {
            let start = title_start(&content, &layout);
            return start + wide(&content.title) > x + width - PAD - title_marks(&content);
        }
        let room = width - 2 * PAD;
        match content.cells.get(column) {
            Some(Cell::Text(text, _)) => wide(text) > room,
            Some(Cell::Marked(_, text)) => wide(text) > room - 16,
            Some(Cell::People(people, names)) => people.len() > 1 || wide(names) > room - 26,
            Some(Cell::Place(title, path)) => wide(title) + wide(path) + 8 > room,
            _ => false,
        }
    }

    fn parts(&self) -> Vec<describe::Part> {
        let imp = self.imp();
        let (content, layout) = (imp.content.borrow(), imp.layout.borrow());
        if !matches!(content.kind, Kind::Task { .. }) {
            return Vec::new();
        }
        let height = self.height() as f32;
        let mut parts = vec![describe::Part {
            kind: "box",
            label: content.title.clone(),
            state: if content.selected { "selected" } else { "" }.into(),
            bounds: Rect::new(layout.left as f32, 0.0, GUTTER as f32, height),
        }];
        if let Some(open) = content.open {
            let x = title_start(&content, &layout) - layout.slot;
            parts.push(describe::Part {
                kind: "arrow",
                label: content.title.clone(),
                state: if open { "open" } else { "closed" }.into(),
                bounds: Rect::new(x as f32, 0.0, layout.slot as f32, height),
            });
        }
        for (column, place) in layout.places.iter().enumerate() {
            let Some((x, width)) = layout.span(column, imp.scroll.get()) else { continue };
            let bounds = Rect::new(x as f32, 0.0, width as f32, height);
            let kind = part_kind(place.property);
            let title = &content.title;
            if column == 0 {
                let sync = match content.sync {
                    SyncState::Synced => "",
                    SyncState::Pending => "pending",
                    SyncState::NeedsAttention => "needs attention",
                };
                parts.push(describe::Part {
                    kind,
                    label: title.clone(),
                    state: sync.into(),
                    bounds,
                });
            } else if let Some(cell) = content.cells.get(column) {
                let label = match kind {
                    "field" => format!("{title} / {}", place.name),
                    _ => title.clone(),
                };
                parts.push(describe::Part { kind, label, state: cell.plain(), bounds });
            }
        }
        parts
    }
}

/// Where the text of the title starts.
fn title_start(content: &Content, layout: &Layout) -> i32 {
    let depth = i32::try_from(content.depth).unwrap_or(0);
    let title = layout.places.first().map_or(0, |title| title.x);
    title + layout.slot + depth * INDENT
}

/// Room at the end of a title for the marks behind it.
fn title_marks(content: &Content) -> i32 {
    let recurring = matches!(content.kind, Kind::Task { recurring: true, .. });
    i32::from(recurring) * 16 + i32::from(content.sync != SyncState::Synced) * 16
}

/// A rectangle inside a cell, leaving out the line below the row.
fn inside(x: i32, width: i32, height: f32, margin: f32) -> Rect {
    Rect::new(x as f32 + margin, margin, width as f32 - 2.0 * margin, height - 1.0 - 2.0 * margin)
}

/// Where text starts in the title column, for the editor and the header.
pub fn text_start(row: Option<&Row>, layout: &Layout) -> Point {
    let x = match row {
        Some(row) => title_start(&row.content(), layout),
        None => layout.places.first().map_or(0, |title| title.x) + layout.slot,
    };
    Point::new(x as f32, 0.0)
}
