//! The widget that holds the chart: one scrollable area made of layers.
//!
//! Each layer is a widget of its own, because GTK keeps the render nodes of a widget until that
//! widget asks to be drawn again. So a hover redraws two light layers and not the plan.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::spoken::SpokenRow;

/// What is drawn on its own, from bottom to top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// Days off, grid lines and row lines.
    Base,
    /// Behind the hovered and the selected rows.
    Tint,
    /// The line for today. Below the bars, whose titles it would cross out.
    Today,
    /// Links, bars and labels.
    Plan,
    /// Pointers to bars that are out of view.
    Signposts,
    /// The task list on the left.
    List,
    /// The dates and the column titles.
    Header,
    /// Everything that follows the pointer: handles, the drag preview, focus, the tooltip.
    Front,
}

impl Layer {
    pub const ALL: [Self; 8] = [
        Self::Base,
        Self::Tint,
        Self::Today,
        Self::Plan,
        Self::Signposts,
        Self::List,
        Self::Header,
        Self::Front,
    ];
}

type Draw = Box<dyn Fn(&gtk::Snapshot)>;

mod sheet {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Default)]
    pub struct Sheet {
        pub draw: OnceCell<Draw>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sheet {
        const NAME: &'static str = "GanttSheet";
        type Type = super::Sheet;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("sheet");
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl std::fmt::Debug for Sheet {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Sheet")
        }
    }

    impl ObjectImpl for Sheet {}

    impl WidgetImpl for Sheet {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(draw) = self.draw.get() {
                draw(snapshot);
            }
        }
    }
}

glib::wrapper! {
    /// One layer.
    pub struct Sheet(ObjectSubclass<sheet::Sheet>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use super::*;

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::Canvas)]
    pub struct Canvas {
        #[property(override_interface = gtk::Scrollable, nullable, get, set = Self::set_hadjustment)]
        hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(override_interface = gtk::Scrollable, nullable, get, set = Self::set_vadjustment)]
        vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(override_interface = gtk::Scrollable, get, set, builder(gtk::ScrollablePolicy::Minimum))]
        hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(override_interface = gtk::Scrollable, get, set, builder(gtk::ScrollablePolicy::Minimum))]
        vscroll_policy: Cell<gtk::ScrollablePolicy>,
        handlers: RefCell<Vec<(gtk::Adjustment, glib::SignalHandlerId)>>,
        pub sheets: OnceCell<Vec<super::Sheet>>,
        pub on_scroll: OnceCell<Box<dyn Fn()>>,
        pub on_resize: OnceCell<Box<dyn Fn(i32, i32)>>,
        /// For screen readers: the list, and its rows from top to bottom.
        pub list: OnceCell<SpokenRow>,
        pub rows: RefCell<Vec<SpokenRow>>,
        /// Rows that somebody may be asking about right now. Dropped a little later.
        pub leaving: RefCell<Vec<SpokenRow>>,
        /// Something changed since the rows were brought up to date.
        pub rows_outdated: Cell<bool>,
        /// The rows are being brought up to date, and GTK looks at them for that.
        pub telling: Cell<bool>,
        /// A row has the focus for screen readers, and not the canvas.
        pub row_focused: Cell<bool>,
        pub on_ask: OnceCell<Box<dyn Fn()>>,
    }

    impl Default for Canvas {
        fn default() -> Self {
            Self {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                handlers: RefCell::default(),
                sheets: OnceCell::new(),
                on_scroll: OnceCell::new(),
                on_resize: OnceCell::new(),
                list: OnceCell::new(),
                rows: RefCell::default(),
                leaving: RefCell::default(),
                rows_outdated: Cell::new(true),
                telling: Cell::new(false),
                row_focused: Cell::new(false),
                on_ask: OnceCell::new(),
            }
        }
    }

    impl std::fmt::Debug for Canvas {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Canvas")
        }
    }

    impl Canvas {
        fn set_hadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            self.follow(&self.hadjustment, adjustment);
        }

        fn set_vadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            self.follow(&self.vadjustment, adjustment);
        }

        fn follow(
            &self,
            place: &RefCell<Option<gtk::Adjustment>>,
            adjustment: Option<gtk::Adjustment>,
        ) {
            if let Some(old) = place.replace(adjustment.clone()) {
                let mut handlers = self.handlers.borrow_mut();
                if let Some(at) = handlers.iter().position(|(a, _)| *a == old) {
                    let (adjustment, id) = handlers.remove(at);
                    adjustment.disconnect(id);
                }
            }
            if let Some(adjustment) = adjustment {
                let this = self.obj().downgrade();
                let id = adjustment.connect_value_changed(move |_| {
                    if let Some(f) = this.upgrade().as_ref().and_then(|c| c.imp().on_scroll.get()) {
                        f();
                    }
                });
                self.handlers.borrow_mut().push((adjustment, id));
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "GanttCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable, gtk::Accessible);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("gantt");
            // It has keys of its own, and menus and forms besides the rows.
            class.set_accessible_role(gtk::AccessibleRole::Application);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Canvas {
        fn dispose(&self) {
            for sheet in self.sheets.get().into_iter().flatten() {
                sheet.unparent();
            }
            // Popovers that are still open.
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Canvas {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            for sheet in self.sheets.get().into_iter().flatten() {
                sheet.allocate(width, height, baseline, None);
            }
            let mut child = self.obj().last_child();
            while let Some(widget) = child {
                if let Some(popover) = widget.downcast_ref::<gtk::Popover>() {
                    popover.present();
                }
                child = widget.prev_sibling();
            }
            if let Some(f) = self.on_resize.get() {
                f(width, height);
            }
        }
    }

    impl AccessibleImpl for Canvas {
        fn platform_state(&self, state: gtk::AccessiblePlatformState) -> bool {
            let hidden = state == gtk::AccessiblePlatformState::Focused && self.row_focused.get();
            !hidden && self.parent_platform_state(state)
        }

        fn first_accessible_child(&self) -> Option<gtk::Accessible> {
            Some(self.obj().list().clone().upcast())
        }
    }

    impl ScrollableImpl for Canvas {
        // The default asks a parent that has none.
        fn border(&self) -> Option<gtk::Border> {
            None
        }
    }
}

glib::wrapper! {
    /// The chart. It takes the focus and all input; the layers only draw.
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Scrollable;
}

impl Canvas {
    /// `draw` is called for a layer whenever that layer has to be drawn again.
    pub fn new(draw: impl Fn(Layer, &gtk::Snapshot) + Clone + 'static) -> Self {
        let this: Self = glib::Object::builder()
            .property("focusable", true)
            .property("overflow", gtk::Overflow::Hidden)
            .build();
        let sheets = Layer::ALL.map(|layer| {
            let sheet: Sheet = glib::Object::builder().property("can-target", false).build();
            let draw = draw.clone();
            let draw: Draw = Box::new(move |snapshot| draw(layer, snapshot));
            // Both are set once, here.
            let _new = sheet.imp().draw.set(draw);
            sheet.set_parent(&this);
            sheet
        });
        let _new = this.imp().sheets.set(sheets.into());
        this
    }

    pub fn on_scroll(&self, f: impl Fn() + 'static) {
        let _new = self.imp().on_scroll.set(Box::new(f));
    }

    pub fn on_resize(&self, f: impl Fn(i32, i32) + 'static) {
        let _new = self.imp().on_resize.set(Box::new(f));
    }

    // ---- Rows for screen readers ----

    /// `f` brings the rows up to date with [`set_rows`](Self::set_rows).
    pub fn on_ask(&self, f: impl Fn() + 'static) {
        let _new = self.imp().on_ask.set(Box::new(f));
    }

    pub fn list(&self) -> &SpokenRow {
        self.imp().list.get_or_init(|| SpokenRow::list(self))
    }

    /// Called when somebody asks what is in the list.
    pub fn first_row(&self) -> Option<SpokenRow> {
        let imp = self.imp();
        if imp.rows_outdated.get()
            && !imp.telling.get()
            && let Some(ask) = imp.on_ask.get()
        {
            imp.rows_outdated.set(false);
            self.telling(ask);
        }
        imp.rows.borrow().first().cloned()
    }

    pub fn rows(&self) -> Vec<SpokenRow> {
        self.imp().rows.borrow().clone()
    }

    pub fn set_rows(&self, rows: Vec<SpokenRow>) {
        let mut old = self.imp().rows.replace(rows.clone());
        old.retain(|row| !rows.contains(row));
        if old.is_empty() {
            return;
        }
        // GTK may be answering a question about one of them.
        let waits = !self.imp().leaving.borrow().is_empty();
        self.imp().leaving.borrow_mut().append(&mut old);
        if !waits {
            let weak = self.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    drop(this.imp().leaving.take());
                }
            });
        }
    }

    /// The rows are brought up to date when somebody asks for them next.
    pub fn outdated_rows(&self) {
        self.imp().rows_outdated.set(true);
    }

    /// Runs what changes the rows, without taking what GTK looks up meanwhile for a question.
    pub fn telling(&self, f: impl FnOnce()) {
        let before = self.imp().telling.replace(true);
        f();
        self.imp().telling.set(before);
    }

    pub fn set_row_focused(&self, on: bool) {
        if self.imp().row_focused.replace(on) != on {
            self.update_platform_state(gtk::AccessiblePlatformState::Focused);
        }
    }

    pub fn row_after(&self, row: &SpokenRow) -> Option<SpokenRow> {
        let rows = self.imp().rows.borrow();
        let at = rows.iter().position(|other| other == row)?;
        rows.get(at + 1).cloned()
    }

    pub fn redraw(&self, layers: &[Layer]) {
        if let Some(sheets) = self.imp().sheets.get() {
            for layer in layers {
                sheets[*layer as usize].queue_draw();
            }
        }
    }
}
