//! The names of the columns. Click to sort, drag to move, drag an edge to resize.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use gtk::graphene::Rect;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, gsk};
use ui_kit::paint::{self, TextCache, TextStyle};
use ui_kit::{Palette, describe};

use crate::columns::Layout;
use crate::row::{PAD, line_color};

/// How close to an edge the pointer has to be to drag it.
const EDGE: i32 = 4;
/// Less than this is a click with an unsteady hand.
const DRAG: f64 = 6.0;

/// What the user wants to do with a column, counted as in the layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Sort(usize),
    ResizeBegin(usize),
    Resize(usize, i32),
    ResizeEnd,
    /// Puts the first before the second.
    Move(usize, usize),
    Menu(usize, gdk::Rectangle),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Drag {
    #[default]
    No,
    /// Pressed, but not moved far yet.
    Maybe(usize),
    /// The column and its width at the start.
    Edge(usize, i32),
    /// The column and where it would go.
    Column(usize, usize),
}

type Handler = Rc<dyn Fn(Ask)>;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Header {
        pub layout: RefCell<Rc<Layout>>,
        pub scroll: Cell<i32>,
        /// The column that decides the order, and whether it is descending.
        pub sort: Cell<Option<(usize, bool)>>,
        pub hover: Cell<Option<usize>>,
        pub(super) drag: Cell<Drag>,
        pub(super) handler: RefCell<Option<Handler>>,
        pub texts: RefCell<Rc<TextCache>>,
    }

    impl fmt::Debug for Header {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Header").field("sort", &self.sort).finish_non_exhaustive()
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Header {
        const NAME: &'static str = "UiTableHeader";
        type Type = super::Header;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("table-header");
            class.set_accessible_role(gtk::AccessibleRole::Row);
        }
    }

    impl ObjectImpl for Header {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().connect_input();
        }
    }

    impl WidgetImpl for Header {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().draw(snapshot);
        }
    }
}

glib::wrapper! {
    pub struct Header(ObjectSubclass<imp::Header>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Header {
    pub fn new(texts: Rc<TextCache>) -> Self {
        let this: Self = glib::Object::builder().property("name", "table-header").build();
        this.imp().texts.replace(texts);
        let weak = this.downgrade();
        describe::set_parts(&this, move || {
            weak.upgrade().map(|header| header.parts()).unwrap_or_default()
        });
        this
    }

    pub fn on_ask(&self, f: impl Fn(Ask) + 'static) {
        self.imp().handler.replace(Some(Rc::new(f)));
    }

    pub fn set_layout(&self, layout: &Rc<Layout>, scroll: i32) {
        let imp = self.imp();
        let same = *imp.layout.borrow() == *layout;
        if imp.scroll.replace(scroll) != scroll || !same {
            imp.layout.replace(layout.clone());
            self.name();
            self.queue_draw();
        }
    }

    pub fn set_sort(&self, sort: Option<(usize, bool)>) {
        if self.imp().sort.replace(sort) != sort {
            self.name();
            self.queue_draw();
        }
    }

    fn name(&self) {
        let imp = self.imp();
        let layout = imp.layout.borrow();
        let sorted = imp.sort.get().and_then(|(column, descending)| {
            let order = if descending { "descending" } else { "ascending" };
            Some(format!("Columns, sorted by {}, {order}", layout.places.get(column)?.name))
        });
        describe::set_label(self, sorted.as_deref().unwrap_or("Columns"));
    }

    fn ask(&self, ask: Ask) {
        let handler = self.imp().handler.borrow().clone();
        if let Some(handler) = handler {
            handler(ask);
        }
    }

    /// The column whose right edge is here.
    fn edge_at(&self, x: i32) -> Option<usize> {
        let imp = self.imp();
        let layout = imp.layout.borrow();
        (0..layout.places.len()).find(|column| {
            layout.span(*column, imp.scroll.get()).is_some_and(|(left, width)| {
                let edge = left + width;
                (*column == 0 || edge >= layout.pinned()) && (x - edge).abs() <= EDGE
            })
        })
    }

    fn column_at(&self, x: i32) -> Option<usize> {
        self.imp().layout.borrow().column_at(x, self.imp().scroll.get())
    }

    /// Before which column something dropped here goes.
    fn drop_at(&self, x: i32) -> usize {
        let imp = self.imp();
        let layout = imp.layout.borrow();
        (1..layout.places.len())
            .find(|column| {
                layout
                    .span(*column, imp.scroll.get())
                    .is_some_and(|(left, width)| x < left + width / 2)
            })
            .unwrap_or(layout.places.len())
    }

    fn connect_input(&self) {
        let drag = gtk::GestureDrag::new();
        let weak = self.downgrade();
        drag.connect_drag_begin(move |_, x, _| {
            let Some(this) = weak.upgrade() else { return };
            let x = x as i32;
            let state = if let Some(column) = this.edge_at(x) {
                let width = this.imp().layout.borrow().places.get(column).map_or(0, |p| p.width);
                this.ask(Ask::ResizeBegin(column));
                Drag::Edge(column, width)
            } else {
                this.column_at(x).map_or(Drag::No, Drag::Maybe)
            };
            this.imp().drag.set(state);
        });
        let weak = self.downgrade();
        drag.connect_drag_update(move |gesture, dx, _| {
            let Some(this) = weak.upgrade() else { return };
            let x = gesture.start_point().map_or(0.0, |(x, _)| x) + dx;
            match this.imp().drag.get() {
                Drag::Edge(column, width) => {
                    this.ask(Ask::Resize(column, width + dx.round() as i32));
                }
                Drag::Maybe(column) | Drag::Column(column, _)
                    if column > 0
                        && (dx.abs() > DRAG
                            || matches!(this.imp().drag.get(), Drag::Column(..))) =>
                {
                    this.imp().drag.set(Drag::Column(column, this.drop_at(x as i32)));
                    this.queue_draw();
                }
                _ => {}
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_end(move |_, dx, _| {
            let Some(this) = weak.upgrade() else { return };
            match this.imp().drag.take() {
                Drag::Edge(..) => this.ask(Ask::ResizeEnd),
                Drag::Column(from, to) => this.ask(Ask::Move(from, to)),
                Drag::Maybe(column) if dx.abs() <= DRAG => this.ask(Ask::Sort(column)),
                _ => {}
            }
            this.queue_draw();
        });
        let weak = self.downgrade();
        drag.connect_cancel(move |_, _| {
            let Some(this) = weak.upgrade() else { return };
            if let Drag::Edge(..) = this.imp().drag.take() {
                this.ask(Ask::ResizeEnd);
            }
            this.queue_draw();
        });
        self.add_controller(drag);

        let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = self.downgrade();
        menu.connect_pressed(move |_, _, x, y| {
            let Some(this) = weak.upgrade() else { return };
            if let Some(column) = this.column_at(x as i32) {
                this.ask(Ask::Menu(column, gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            }
        });
        self.add_controller(menu);

        let motion = gtk::EventControllerMotion::new();
        let weak = self.downgrade();
        motion.connect_motion(move |_, x, _| {
            let Some(this) = weak.upgrade() else { return };
            let edge = this.edge_at(x as i32).is_some();
            this.set_cursor_from_name(edge.then_some("col-resize"));
            this.set_hover(if edge { None } else { this.column_at(x as i32) });
        });
        let weak = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(this) = weak.upgrade() {
                this.set_hover(None);
            }
        });
        self.add_controller(motion);
    }

    fn set_hover(&self, hover: Option<usize>) {
        if self.imp().hover.replace(hover) != hover {
            self.queue_draw();
        }
    }

    fn draw(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let palette = Palette::current();
        let layout = imp.layout.borrow();
        let texts = imp.texts.borrow();
        let (width, height) = (self.width() as f32, self.height() as f32);
        let all = Rect::new(0.0, 0.0, width, height);
        snapshot.append_color(&palette.view_bg, &all);
        let middle = ((height - 1.0) / 2.0).floor();
        let dragged = match imp.drag.get() {
            Drag::Column(column, _) => Some(column),
            _ => None,
        };
        let draw = |column: usize| {
            let Some((x, wide)) = layout.span(column, imp.scroll.get()) else { return };
            let Some(place) = layout.places.get(column) else { return };
            let sorted = imp.sort.get().filter(|(sorted, _)| *sorted == column);
            let hot = imp.hover.get() == Some(column) || dragged == Some(column);
            if hot {
                let rect = Rect::new(x as f32 + 1.0, 3.0, wide as f32 - 2.0, height - 7.0);
                paint::fill(snapshot, rect, 5.0, palette.hover);
            }
            let color = if hot || sorted.is_some() { palette.fg } else { palette.dim };
            let start = if column == 0 { x + layout.slot } else { x + PAD };
            let end = x + wide - PAD - if sorted.is_some() { 12 } else { 0 };
            if end > start {
                let line = texts.line(self, &place.name, end - start, TextStyle::SmallBold);
                let used = texts.draw(snapshot, &line, (start as f32, middle), color);
                if let Some((_, descending)) = sorted {
                    let x = start as f32 + used + 5.0;
                    arrow(snapshot, x, middle, descending, color);
                }
            }
            if imp.hover.get().is_some() || dragged.is_some() {
                let edge = Rect::new((x + wide - 1) as f32, 7.0, 1.0, height - 15.0);
                snapshot.append_color(&line_color(&palette), &edge);
            }
        };
        let pinned = layout.pinned() as f32;
        snapshot.push_clip(&Rect::new(pinned, 0.0, (width - pinned).max(0.0), height));
        (1..layout.places.len()).for_each(draw);
        if let Drag::Column(_, to) = imp.drag.get() {
            let x = match layout.span(to, imp.scroll.get()) {
                Some((x, _)) => x,
                None => layout.right - imp.scroll.get(),
            };
            let line = Rect::new(x as f32 - 1.0, 2.0, 2.0, height - 4.0);
            snapshot.append_color(&palette.accent, &line);
        }
        if imp.scroll.get() > 0 {
            snapshot.append_color(&line_color(&palette), &Rect::new(pinned, 0.0, 1.0, height));
        }
        snapshot.pop();
        draw(0);
        snapshot.append_color(&line_color(&palette), &Rect::new(0.0, height - 1.0, width, 1.0));
    }

    fn parts(&self) -> Vec<describe::Part> {
        let imp = self.imp();
        let layout = imp.layout.borrow();
        let parts = layout.places.iter().enumerate().filter_map(|(column, place)| {
            let (x, width) = layout.span(column, imp.scroll.get())?;
            let state = match imp.sort.get() {
                Some((sorted, descending)) if sorted == column => {
                    if descending {
                        "descending"
                    } else {
                        "ascending"
                    }
                }
                _ => "",
            };
            Some(describe::Part {
                kind: "column",
                label: place.name.clone(),
                state: state.into(),
                bounds: Rect::new(x as f32, 0.0, width as f32, self.height() as f32),
            })
        });
        parts.collect()
    }
}

/// Points down if the largest is on top.
fn arrow(snapshot: &gtk::Snapshot, x: f32, y: f32, descending: bool, color: gdk::RGBA) {
    let (base, tip) = if descending { (y - 2.0, y + 3.0) } else { (y + 2.0, y - 3.0) };
    let path = gsk::PathBuilder::new();
    path.move_to(x, base);
    path.line_to(x + 8.0, base);
    path.line_to(x + 4.0, tip);
    path.close();
    snapshot.append_fill(&path.to_path(), gsk::FillRule::Winding, &color);
}
