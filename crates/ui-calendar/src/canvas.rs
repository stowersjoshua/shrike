//! The grid of weeks: one widget that scrolls through three centuries and paints what is visible.
//!
//! Each week is painted once into a render node and kept until the tasks, the size or the colors
//! change. Scrolling only moves these nodes; the pointer, the selection and drags are painted on
//! top of them.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, gsk};
use model::TaskId;
use serde::{Deserialize, Serialize};
use ui_kit::paint::{TextCache, TextStyle};
use ui_kit::{Density, Palette, Signal, Subscription, ViewContext, describe};

use crate::cursor::{Cursor, On};
use crate::drag::Drag;
use crate::layout::{Day, Days, Grid, Hit, Metrics, Segment, Week, WeekLayout, column_of, week_of};
use crate::plan::Plan;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Month,
    /// A single week as high as the window.
    Week,
}

/// A week as it was last painted.
#[derive(Debug, Default)]
pub struct Painted {
    pub layout: WeekLayout,
    pub node: OnceCell<Option<gsk::RenderNode>>,
}

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Canvas)]
    pub struct Canvas {
        #[property(get, set, nullable, override_interface = gtk::Scrollable)]
        hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        vadjustment: RefCell<Option<gtk::Adjustment>>,
        // The grid has no natural size to scroll at, so neither policy means anything.
        #[property(name = "hscroll-policy", type = gtk::ScrollablePolicy, get = Self::policy, set = Self::set_policy, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        hscroll_policy: std::marker::PhantomData<gtk::ScrollablePolicy>,
        #[property(name = "vscroll-policy", type = gtk::ScrollablePolicy, get = Self::policy, set = Self::set_policy, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        vscroll_policy: std::marker::PhantomData<gtk::ScrollablePolicy>,
        scrolled: RefCell<Option<glib::SignalHandlerId>>,

        pub context: OnceCell<ViewContext>,
        pub plan: RefCell<Option<Rc<Plan>>>,
        pub mode: Cell<Mode>,
        /// The week at the top edge, with a fraction. It stays when the size changes.
        pub top: Cell<f64>,
        /// Today stays in view while the size changes, until something scrolls.
        pub wants_today: Cell<bool>,
        pub row: Cell<f64>,
        pub metrics: Cell<Option<Metrics>>,
        pub text: TextCache,
        /// Changes with the font, its size and the scale of the screen.
        pub font: Cell<u32>,
        pub weeks: RefCell<HashMap<Week, Rc<Painted>>>,

        pub day: Cell<Day>,
        pub on_more: Cell<bool>,
        /// Where a range of days that is selected with the keyboard began.
        pub range: Cell<Option<Day>>,
        pub hover: Cell<Option<Hit>>,
        pub pointer: Cell<Option<(f64, f64)>>,
        pub drag: RefCell<Option<Drag>>,
        /// Why something was not done, shown for a moment.
        pub note: Cell<Option<(&'static str, (f64, f64))>>,
        pub note_timer: RefCell<Option<glib::SourceId>>,
        /// The drag of this press is over although the button is still held.
        pub is_let_go: Cell<bool>,
        pub edge_scroll: RefCell<Option<gtk::TickCallbackId>>,
        pub animation: RefCell<Option<adw::TimedAnimation>>,

        pub on_scroll: Signal<()>,
        pub on_more_opened: Signal<Day>,
    }

    impl std::fmt::Debug for super::Drag {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "Drag({:?} from {} to {})", self.kind, self.from, self.to)
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "CalendarCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("calendar-grid");
            class.set_accessible_role(gtk::AccessibleRole::Group);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Canvas {
        fn constructed(&self) {
            self.parent_constructed();
            let widget = self.obj();
            widget.set_focusable(true);
            widget.set_has_tooltip(true);
            widget.set_overflow(gtk::Overflow::Hidden);
        }

        fn dispose(&self) {
            self.set_vadjustment(None);
        }
    }

    impl ScrollableImpl for Canvas {}

    impl WidgetImpl for Canvas {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            self.obj().check_font();
            let (min, natural) = match orientation {
                gtk::Orientation::Horizontal => (7 * 24, 840),
                _ => (self.obj().metrics().min_row() as i32, 780),
            };
            (min, natural, -1, -1)
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            self.obj().resized();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            self.obj().paint(snapshot);
        }
    }

    impl Canvas {
        fn policy(&self) -> gtk::ScrollablePolicy {
            gtk::ScrollablePolicy::Minimum
        }

        fn set_policy(&self, _: gtk::ScrollablePolicy) {}

        fn set_vadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            if let Some(old) = self.vadjustment.take()
                && let Some(handler) = self.scrolled.take()
            {
                old.disconnect(handler);
            }
            let Some(adjustment) = adjustment else { return };
            let weak = self.obj().downgrade();
            let handler = adjustment.connect_value_changed(move |adjustment| {
                if let Some(this) = weak.upgrade() {
                    this.scrolled(adjustment.value());
                }
            });
            self.scrolled.replace(Some(handler));
            self.vadjustment.replace(Some(adjustment));
            self.obj().configure();
        }

        /// Changes the range without taking the rounded value for a movement of the user.
        pub fn quietly(&self, change: impl FnOnce(&gtk::Adjustment)) {
            let adjustment = self.vadjustment.borrow().clone();
            let Some(adjustment) = adjustment else { return };
            let handler = self.scrolled.borrow();
            if let Some(handler) = handler.as_ref() {
                adjustment.block_signal(handler);
            }
            change(&adjustment);
            if let Some(handler) = handler.as_ref() {
                adjustment.unblock_signal(handler);
            }
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Scrollable, gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub fn new(context: &ViewContext, days: Days) -> Self {
        let this: Self = glib::Object::builder().build();
        let today = days.number(context.data.clock().today());
        let imp = this.imp();
        // Set only here, so there is no older value it could collide with.
        let _first = imp.context.set(context.clone());
        imp.plan.replace(Some(Rc::new(Plan::empty(days, today))));
        imp.day.set(today);
        imp.wants_today.set(true);
        this.set_widget_name("calendar-grid");
        describe::set_label(&this, "Calendar");

        let weak = this.downgrade();
        describe::set_parts(&this, move || {
            weak.upgrade().map(|this| this.parts()).unwrap_or_default()
        });
        let changed = |f: fn(&Self)| {
            let weak = this.downgrade();
            move || {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            }
        };
        Palette::on_change(changed(Self::repaint)).tie(&this);
        context.selection.on_change(changed(Self::selection_changed)).tie(&this);
        context.prefs.on_change(changed(Self::density_changed)).tie(&this);
        this.connect_input();
        this
    }

    pub fn context(&self) -> Option<&ViewContext> {
        self.imp().context.get()
    }

    pub fn plan(&self) -> Rc<Plan> {
        let plan = self.imp().plan.borrow().clone();
        plan.unwrap_or_else(|| {
            Rc::new(Plan::empty(Days::starting_on(jiff::civil::Weekday::Sunday), 0))
        })
    }

    /// Shows other tasks. The scroll position stays, and so does a drag, unless somebody else
    /// changed what is being dragged.
    pub fn set_plan(&self, plan: Plan) {
        self.imp().plan.replace(Some(Rc::new(plan)));
        self.repaint();
        self.plan_changed();
    }

    /// The month or week at the top changed, by any kind of scrolling.
    pub fn on_scroll(&self, f: impl Fn() + 'static) -> Subscription {
        self.imp().on_scroll.connect(move |()| f())
    }

    /// The number of hidden tasks of a day was clicked.
    pub fn on_more(&self, f: impl Fn(Day) + 'static) -> Subscription {
        self.imp().on_more_opened.connect(move |day| f(*day))
    }

    fn repaint(&self) {
        self.imp().weeks.borrow_mut().clear();
        self.queue_draw();
    }

    /// Forgets what was measured with another font. GTK measures again when the font changes.
    pub fn check_font(&self) {
        let imp = self.imp();
        let serial = self.pango_context().serial();
        if imp.font.replace(serial) != serial {
            imp.text.clear();
            imp.metrics.set(None);
            imp.weeks.borrow_mut().clear();
        }
    }

    fn density_changed(&self) {
        self.imp().metrics.set(None);
        self.queue_resize();
    }

    /// Sizes for the current font, measured once.
    pub fn metrics(&self) -> Metrics {
        let imp = self.imp();
        if let Some(metrics) = imp.metrics.get() {
            return metrics;
        }
        let height = |style| {
            let line = imp.text.line(self, "Ág", -1, style);
            f64::from(line.pixel_size().1)
        };
        let small = height(TextStyle::Small);
        let density = self.context().map(|context| context.prefs.get().density);
        let roomy = if density == Some(Density::Comfortable) { 4.0 } else { 0.0 };
        let metrics = match imp.mode.get() {
            Mode::Month => {
                let bar = small.max(14.0) + 3.0 + roomy;
                Metrics { head: small.max(14.0) + 8.0, bar, lane: bar + 2.0 }
            }
            Mode::Week => {
                let bar = height(TextStyle::Body).max(18.0) + 8.0 + roomy;
                Metrics { head: small.max(14.0) + 14.0, bar, lane: bar + 4.0 }
            }
        };
        imp.metrics.set(Some(metrics));
        metrics
    }

    pub fn grid(&self) -> Grid {
        let imp = self.imp();
        let row = imp.row.get().max(1.0);
        Grid {
            width: self.width().into(),
            height: self.height().into(),
            row,
            scroll: imp.top.get() * row,
            metrics: self.metrics(),
        }
    }

    // Weeks

    pub fn week(&self, week: Week) -> Rc<Painted> {
        let imp = self.imp();
        if let Some(known) = imp.weeks.borrow().get(&week) {
            return known.clone();
        }
        let grid = self.grid();
        let segments = self.plan();
        let segments = segments.lanes.week(week);
        let layout = WeekLayout::fit(segments, grid.metrics.capacity(grid.row));
        let painted = Rc::new(Painted { layout, node: OnceCell::new() });
        let mut weeks = imp.weeks.borrow_mut();
        // A year around what is visible; scrolling through a century must not keep all of it.
        if weeks.len() > 60 {
            weeks.retain(|other, _| (other - week).abs() < 26);
        }
        weeks.insert(week, painted.clone());
        painted
    }

    pub fn layout(&self, week: Week) -> WeekLayout {
        self.week(week).layout.clone()
    }

    /// The visible bars of the given tasks.
    pub fn bars(&self, of: impl Fn(TaskId) -> bool) -> Vec<(Week, Segment)> {
        let plan = self.plan();
        let weeks = self.grid().weeks();
        weeks
            .flat_map(|week| {
                let shown = self.week(week).layout.shown.clone();
                shown.into_iter().map(move |segment| (week, segment))
            })
            .filter(|(_, segment)| of(plan.spans[segment.span].task))
            .collect()
    }

    /// The task's first visible bar, or the number that stands for it.
    pub fn anchor(&self, task: TaskId) -> Option<gdk::Rectangle> {
        let plan = self.plan();
        let span = plan.spans[plan.position(task)?];
        let grid = self.grid();
        let mut bars = self.bars(|other| other == task).into_iter();
        // The part next to the cursor, if there is one.
        let near = bars.clone().find(|(week, _)| *week == week_of(self.imp().day.get()));
        let rect = if let Some((week, segment)) = near.or_else(|| bars.next()) {
            grid.bar(week, &segment)
        } else {
            let day = self.imp().day.get().clamp(span.first, span.last);
            let week = week_of(day);
            if !grid.weeks().contains(&week) {
                return None;
            }
            grid.more(day, &self.week(week).layout)
        };
        let rect = [rect.x, rect.y, rect.width, rect.height].map(|n| n.round() as i32);
        Some(gdk::Rectangle::new(rect[0], rect[1], rect[2], rect[3]))
    }

    /// Where the number of hidden tasks of a day is.
    pub fn more_rect(&self, day: Day) -> gdk::Rectangle {
        let rect = self.grid().more(day, &self.week(week_of(day)).layout);
        let [x, y, width, height] = [rect.x, rect.y, rect.width, rect.height].map(|n| n as i32);
        gdk::Rectangle::new(x, y, width, height)
    }

    /// The days chosen with Shift and the arrows, in order.
    pub fn range(&self) -> Option<(Day, Day)> {
        let (from, to) = (self.imp().range.get()?, self.imp().day.get());
        Some((from.min(to), from.max(to)))
    }

    // Cursor

    /// Where the keyboard is. The task under it is the one the selection's cursor is on, as long
    /// as that is visible on the cursor's day.
    pub fn cursor(&self) -> Cursor {
        let imp = self.imp();
        let day = imp.day.get();
        if imp.on_more.get() {
            return Cursor { day, on: On::More };
        }
        let task = self.context().and_then(|context| context.selection.cursor());
        let span = task.and_then(|task| self.plan().position(task));
        let painted = self.week(week_of(day));
        let span = span.filter(|s| painted.layout.on(column_of(day)).any(|bar| bar.span == *s));
        Cursor { day, on: span.map_or(On::Day, On::Span) }
    }

    /// Something else selected a task, such as the search or another view.
    fn selection_changed(&self) {
        let imp = self.imp();
        let plan = self.plan();
        let task = self.context().and_then(|context| context.selection.cursor());
        if let Some(at) = task.and_then(|task| plan.position(task)) {
            let span = plan.spans[at];
            if !span.covers(imp.day.get()) {
                imp.day.set(span.first);
            }
            imp.range.set(None);
        }
        self.queue_draw();
    }
}
