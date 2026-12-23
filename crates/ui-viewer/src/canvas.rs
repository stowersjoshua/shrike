//! A picture that fits into its place, or is larger than that and can be moved.
//!
//! It scrolls itself. What stays is the point of the picture in the middle of the widget, so that
//! zooming and new sizes of the window do not lose the place.

use std::cell::{Cell, RefCell};

use gtk::graphene::Rect;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, gsk};
use ui_kit::{Signal, Subscription, describe};

use crate::read::Picture;

/// Steps of the plus and minus keys. Real size is one of them.
const STEPS: [f64; 18] = [
    0.05, 0.1, 0.15, 0.25, 0.33, 0.5, 0.67, 0.8, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 12.0, 16.0,
];
const LARGEST: f64 = 16.0;
/// One notch of a wheel.
const NOTCH: f64 = 1.15;
/// Touchpads tell pixels instead of notches.
const PIXELS_IN_NOTCH: f64 = 40.0;
/// Free space around a picture that fits.
const EDGE: f64 = 12.0;
/// The side of a square behind transparent pictures.
const SQUARE: f32 = 8.0;

/// How large the picture is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Zoom {
    /// All of it can be seen, at most in its real size.
    #[default]
    Fit,
    /// Pixels of the screen for each one of the picture.
    By(f64),
}

mod imp {
    use super::*;

    #[derive(Debug, Default, glib::Properties)]
    #[properties(wrapper_type = super::Canvas)]
    pub struct Canvas {
        #[property(get, set = Self::set_hadjustment, nullable, override_interface = gtk::Scrollable)]
        hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(get, set = Self::set_vadjustment, nullable, override_interface = gtk::Scrollable)]
        vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(name = "hscroll-policy", type = gtk::ScrollablePolicy, get = Self::policy, set = Self::set_policy, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        hscroll_policy: std::marker::PhantomData<gtk::ScrollablePolicy>,
        #[property(name = "vscroll-policy", type = gtk::ScrollablePolicy, get = Self::policy, set = Self::set_policy, override_interface = gtk::Scrollable, builder(gtk::ScrollablePolicy::Minimum))]
        vscroll_policy: std::marker::PhantomData<gtk::ScrollablePolicy>,
        handlers: RefCell<[Option<glib::SignalHandlerId>; 2]>,

        pub(super) picture: RefCell<Option<Picture>>,
        pub(super) zoom: Cell<Zoom>,
        /// The point in the middle, as a part of the width and height.
        pub(super) middle: Cell<(f64, f64)>,
        /// The code moves the picture, not the user.
        pub(super) is_moving: Cell<bool>,
        pub(super) pointer: Cell<Option<(f64, f64)>>,
        /// The scale when two fingers began to pinch.
        pub(super) pinched: Cell<f64>,
        /// The scroll position when the picture was taken hold of.
        pub(super) held: Cell<(f64, f64)>,
        pub(super) zoomed: Signal<()>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "ViewerCanvas";
        type Type = super::Canvas;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("viewer-picture");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    #[glib::derived_properties]
    impl ObjectImpl for Canvas {
        fn constructed(&self) {
            self.parent_constructed();
            let widget = self.obj();
            widget.set_focusable(true);
            widget.set_overflow(gtk::Overflow::Hidden);
        }

        fn dispose(&self) {
            self.set_hadjustment(None);
            self.set_vadjustment(None);
        }
    }

    impl ScrollableImpl for Canvas {}

    impl WidgetImpl for Canvas {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            (1, 1, -1, -1)
        }

        fn size_allocate(&self, _: i32, _: i32, _: i32) {
            let canvas = self.obj();
            canvas.arrange();
            // Later, because the bars around it cannot change while all of them get their size.
            let weak = canvas.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(canvas) = weak.upgrade() {
                    canvas.imp().zoomed.emit(&());
                }
            });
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

        fn set_hadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            self.follow(0, &self.hadjustment, adjustment);
        }

        fn set_vadjustment(&self, adjustment: Option<gtk::Adjustment>) {
            self.follow(1, &self.vadjustment, adjustment);
        }

        fn follow(
            &self,
            side: usize,
            place: &RefCell<Option<gtk::Adjustment>>,
            new: Option<gtk::Adjustment>,
        ) {
            let handler = self.handlers.borrow_mut()[side].take();
            if let (Some(old), Some(handler)) = (place.take(), handler) {
                old.disconnect(handler);
            }
            let Some(new) = new else { return };
            let weak = self.obj().downgrade();
            let handler = new.connect_value_changed(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.scrolled();
                }
            });
            self.handlers.borrow_mut()[side] = Some(handler);
            place.replace(Some(new));
            self.obj().queue_allocate();
        }
    }
}

glib::wrapper! {
    pub struct Canvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Scrollable, gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Canvas {
    pub(crate) fn new() -> Self {
        let this: Self = glib::Object::builder().build();
        this.set_widget_name("viewer-picture");
        let weak = this.downgrade();
        describe::set_parts(&this, move || {
            weak.upgrade().and_then(|this| this.part()).into_iter().collect()
        });
        this.connect_scale_factor_notify(|this| this.queue_allocate());
        this.connect_pointer();
        this
    }

    /// Shows another picture, all of it.
    pub(crate) fn show(&self, picture: Option<Picture>) {
        let imp = self.imp();
        imp.picture.replace(picture);
        imp.zoom.set(Zoom::Fit);
        imp.middle.set((0.5, 0.5));
        self.changed();
    }

    /// The zoom changed, also because the window did.
    pub(crate) fn on_zoom(&self, f: impl Fn() + 'static) -> Subscription {
        self.imp().zoomed.connect(move |()| f())
    }

    /// Width and height in its own pixels.
    pub(crate) fn pixels(&self) -> Option<(i32, i32)> {
        let picture = self.imp().picture.borrow();
        picture.as_ref().map(|picture| (picture.texture.width(), picture.texture.height()))
    }

    /// Pixels of the screen for each one of the picture.
    pub(crate) fn scale(&self) -> f64 {
        match self.imp().zoom.get() {
            Zoom::Fit => self.fitting(),
            Zoom::By(zoom) => zoom,
        }
    }

    pub(crate) fn zoom_in(&self) {
        let now = self.scale();
        let next = STEPS.into_iter().find(|step| *step > now * 1.01);
        self.zoom_to(next.unwrap_or(LARGEST), None);
    }

    pub(crate) fn zoom_out(&self) {
        let now = self.scale();
        let next = STEPS.into_iter().rev().find(|step| *step < now * 0.99);
        self.zoom_to(next.unwrap_or(0.0), None);
    }

    /// Between all of the picture and its real size. `at` stays where it is.
    pub(crate) fn toggle_zoom(&self, at: Option<(f64, f64)>) {
        let is_fitting = self.imp().zoom.get() == Zoom::Fit;
        self.zoom_to(if is_fitting { 1.0 } else { 0.0 }, at);
    }

    /// Moves what is seen, in parts of the widget.
    pub(crate) fn go(&self, right: f64, down: f64) {
        for (adjustment, part) in [(self.hadjustment(), right), (self.vadjustment(), down)] {
            if let Some(adjustment) = adjustment {
                adjustment.set_value(adjustment.value() + part * adjustment.page_size());
            }
        }
    }

    /// Pixels of the screen for each unit that widgets are measured in.
    fn density(&self) -> f64 {
        let surface = self.native().and_then(|native| native.surface());
        surface.map_or(1.0, |surface| surface.scale()).max(0.1)
    }

    fn fitting(&self) -> f64 {
        let Some((width, height)) = self.pixels() else { return 1.0 };
        let room = |size: i32| (f64::from(size) - 2.0 * EDGE).max(1.0) * self.density();
        let fits = (room(self.width()) / f64::from(width.max(1)))
            .min(room(self.height()) / f64::from(height.max(1)));
        fits.min(1.0)
    }

    /// How much space the picture takes, also outside of the widget.
    fn extent(&self) -> (f64, f64) {
        let (width, height) = self.pixels().unwrap_or((0, 0));
        let scale = self.scale() / self.density();
        (f64::from(width) * scale, f64::from(height) * scale)
    }

    /// Where the picture begins.
    fn origin(&self) -> (f64, f64) {
        let (width, height) = self.extent();
        let (x, y) = self.imp().middle.get();
        let start = |room: i32, size: f64, middle: f64| {
            let room = f64::from(room);
            if size <= room { (room - size) / 2.0 } else { room / 2.0 - middle * size }
        };
        // On whole pixels of the screen, or a picture in its real size would be blurred.
        let sharp = |value: f64| (value * self.density()).round() / self.density();
        (sharp(start(self.width(), width, x)), sharp(start(self.height(), height, y)))
    }

    fn zoom_to(&self, zoom: f64, at: Option<(f64, f64)>) {
        let imp = self.imp();
        if self.pixels().is_none() {
            return;
        }
        let room = (f64::from(self.width()), f64::from(self.height()));
        let at = at.unwrap_or((room.0 / 2.0, room.1 / 2.0));
        let (origin, extent) = (self.origin(), self.extent());
        // The part of the picture that is below that point.
        let below = ((at.0 - origin.0) / extent.0.max(1.0), (at.1 - origin.1) / extent.1.max(1.0));
        let zoom = zoom.min(LARGEST);
        imp.zoom.set(if zoom <= self.fitting() { Zoom::Fit } else { Zoom::By(zoom) });
        let extent = self.extent();
        let middle = |below: f64, at: f64, room: f64, extent: f64| {
            below.clamp(0.0, 1.0) + (room / 2.0 - at) / extent.max(1.0)
        };
        imp.middle.set((
            middle(below.0, at.0, room.0, extent.0),
            middle(below.1, at.1, room.1, extent.1),
        ));
        self.changed();
    }

    fn changed(&self) {
        self.arrange();
        self.queue_draw();
        self.imp().zoomed.emit(&());
    }

    /// Tells the scroll bars, after the size of anything changed.
    fn arrange(&self) {
        let imp = self.imp();
        let (width, height) = self.extent();
        let (x, y) = imp.middle.get();
        let side = |adjustment: Option<gtk::Adjustment>, room: i32, size: f64, middle: f64| {
            let room = f64::from(room).max(1.0);
            let end = size.max(room);
            let value = (middle * size - room / 2.0).clamp(0.0, end - room);
            if let Some(adjustment) = adjustment {
                adjustment.configure(value, 0.0, end, room * 0.1, room * 0.9, room);
            }
            if size <= room { 0.5 } else { (value + room / 2.0) / size }
        };
        imp.is_moving.set(true);
        let middle = (
            side(self.hadjustment(), self.width(), width, x),
            side(self.vadjustment(), self.height(), height, y),
        );
        imp.is_moving.set(false);
        imp.middle.set(middle);
        self.set_cursor_from_name(self.is_movable().then_some("grab"));
    }

    fn is_movable(&self) -> bool {
        let (width, height) = self.extent();
        width > f64::from(self.width()) || height > f64::from(self.height())
    }

    /// Somebody moved a scroll bar, the wheel or the picture.
    fn scrolled(&self) {
        let imp = self.imp();
        if imp.is_moving.get() {
            return;
        }
        let (width, height) = self.extent();
        let side = |adjustment: Option<gtk::Adjustment>, size: f64| match adjustment {
            Some(a) if size > a.page_size() => (a.value() + a.page_size() / 2.0) / size,
            _ => 0.5,
        };
        imp.middle.set((side(self.hadjustment(), width), side(self.vadjustment(), height)));
        self.queue_draw();
    }

    fn connect_pointer(&self) {
        let with = |f: fn(&Self, f64, f64)| {
            let weak = self.downgrade();
            move |x, y| {
                if let Some(this) = weak.upgrade() {
                    f(&this, x, y);
                }
            }
        };
        let motion = gtk::EventControllerMotion::new();
        let moved = with(|this, x, y| this.imp().pointer.set(Some((x, y))));
        motion.connect_enter({
            let moved = moved.clone();
            move |_, x, y| moved(x, y)
        });
        motion.connect_motion(move |_, x, y| moved(x, y));
        self.add_controller(motion);

        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        let weak = self.downgrade();
        wheel.connect_scroll(move |wheel, _, down| {
            let is_zoom = wheel.current_event_state().contains(gdk::ModifierType::CONTROL_MASK);
            let Some(this) = weak.upgrade().filter(|_| is_zoom) else {
                return glib::Propagation::Proceed;
            };
            let notches = match wheel.unit() {
                gdk::ScrollUnit::Surface => down / PIXELS_IN_NOTCH,
                _ => down,
            };
            this.zoom_to(this.scale() * NOTCH.powf(-notches), this.imp().pointer.get());
            glib::Propagation::Stop
        });
        self.add_controller(wheel);

        let pinch = gtk::GestureZoom::new();
        let weak = self.downgrade();
        pinch.connect_begin(move |_, _| {
            if let Some(this) = weak.upgrade() {
                this.imp().pinched.set(this.scale());
            }
        });
        let weak = self.downgrade();
        pinch.connect_scale_changed(move |pinch, scale| {
            if let Some(this) = weak.upgrade() {
                this.zoom_to(this.imp().pinched.get() * scale, pinch.bounding_box_center());
            }
        });
        self.add_controller(pinch);

        let click = gtk::GestureClick::new();
        let pressed = with(|this, x, y| this.toggle_zoom(Some((x, y))));
        let weak = self.downgrade();
        click.connect_pressed(move |_, times, x, y| {
            if let Some(this) = weak.upgrade() {
                this.grab_focus();
            }
            if times == 2 {
                pressed(x, y);
            }
        });
        self.add_controller(click);
        self.connect_drag();
    }

    fn connect_drag(&self) {
        let drag = gtk::GestureDrag::new();
        let value = |adjustment: Option<gtk::Adjustment>| adjustment.map_or(0.0, |a| a.value());
        let weak = self.downgrade();
        drag.connect_drag_begin(move |drag, _, _| {
            let device = drag.current_event_device();
            // The scrolled window moves it with a finger.
            let is_finger = device.is_some_and(|d| d.source() == gdk::InputSource::Touchscreen);
            match weak.upgrade() {
                Some(this) if this.is_movable() && !is_finger => {
                    this.imp().held.set((value(this.hadjustment()), value(this.vadjustment())));
                    this.set_cursor_from_name(Some("grabbing"));
                }
                _ => {
                    drag.set_state(gtk::EventSequenceState::Denied);
                }
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_update(move |_, right, down| {
            let Some(this) = weak.upgrade() else { return };
            let (x, y) = this.imp().held.get();
            if let Some(adjustment) = this.hadjustment() {
                adjustment.set_value(x - right);
            }
            if let Some(adjustment) = this.vadjustment() {
                adjustment.set_value(y - down);
            }
        });
        let weak = self.downgrade();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(this) = weak.upgrade() {
                this.set_cursor_from_name(this.is_movable().then_some("grab"));
            }
        });
        self.add_controller(drag);
    }

    fn paint(&self, snapshot: &gtk::Snapshot) {
        let picture = self.imp().picture.borrow();
        let Some(picture) = picture.as_ref() else { return };
        let (x, y) = self.origin();
        let (width, height) = self.extent();
        let area = Rect::new(x as f32, y as f32, width as f32, height as f32);
        if picture.is_transparent {
            paint_squares(snapshot, &area);
        }
        let scale = self.scale();
        let filter = if scale < 1.0 {
            gsk::ScalingFilter::Trilinear
        } else if scale > 1.0 {
            gsk::ScalingFilter::Linear
        } else {
            gsk::ScalingFilter::Nearest
        };
        snapshot.append_scaled_texture(&picture.texture, filter, &area);
    }

    fn part(&self) -> Option<describe::Part> {
        let (width, height) = self.pixels()?;
        let (x, y) = self.origin();
        let (wide, high) = self.extent();
        let all = Rect::new(x as f32, y as f32, wide as f32, high as f32);
        let room = Rect::new(0.0, 0.0, self.width() as f32, self.height() as f32);
        Some(describe::Part {
            kind: "picture",
            label: describe::label(self).unwrap_or_default(),
            state: format!("{width} × {height} at {}", percent(self.scale())),
            bounds: all.intersection(&room)?,
        })
    }
}

/// "62%"
pub(crate) fn percent(scale: f64) -> String {
    match scale * 100.0 {
        small if small < 0.95 => format!("{small:.1}%"),
        other => format!("{other:.0}%"),
    }
}

/// Behind what can be seen through. The same in light and dark, because the picture is the same
/// too, and most of these are drawn for paper.
fn paint_squares(snapshot: &gtk::Snapshot, area: &Rect) {
    let gray = |value: f32| gdk::RGBA::new(value, value, value, 1.0);
    let (light, dark) = (gray(0.98), gray(0.89));
    let tile = Rect::new(area.x(), area.y(), 2.0 * SQUARE, 2.0 * SQUARE);
    snapshot.append_color(&light, area);
    snapshot.push_repeat(area, Some(&tile));
    for offset in [0.0, SQUARE] {
        let square = Rect::new(area.x() + offset, area.y() + offset, SQUARE, SQUARE);
        snapshot.append_color(&dark, &square);
    }
    snapshot.pop();
}
