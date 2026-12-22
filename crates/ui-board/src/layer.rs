//! What lies over the board during a drag: the cards under the pointer, and why they cannot be
//! dropped there.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gdk::RGBA;
use gtk::graphene::{Point, Rect};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, gsk, pango};
use ui_kit::paint::{self, TextStyle};
use ui_kit::{Palette, Signal, Subscription, color, describe, format};

use crate::card::{Draw, Look};
use crate::cell::Shared;
use crate::facts::Facts;
use crate::measure::title_layout;

mod imp {
    use super::*;

    /// Cards in the air.
    #[derive(Debug)]
    pub struct Lifted {
        pub shared: Rc<Shared>,
        pub facts: Facts,
        pub title: pango::Layout,
        pub count: usize,
        pub grip: (f64, f64),
        pub size: (f32, f32),
    }

    #[derive(Debug, Default)]
    pub struct DragLayer {
        pub lifted: RefCell<Option<Lifted>>,
        pub at: Cell<(f64, f64)>,
        /// A remark below the card.
        pub caption: RefCell<Option<String>>,
        pub scrolling: Cell<bool>,
        pub on_style: Signal<()>,
        /// The font that was measured with last.
        pub font: RefCell<Option<(u32, Option<String>)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DragLayer {
        const NAME: &'static str = "UiBoardDragLayer";
        type Type = super::DragLayer;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("board-drag-layer");
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for DragLayer {
        fn constructed(&self) {
            self.parent_constructed();
            let widget = self.obj();
            widget.set_can_target(false);
            let weak = widget.downgrade();
            describe::set_parts(&*widget, move || {
                weak.upgrade().and_then(|layer| layer.part()).into_iter().collect()
            });
        }
    }

    impl WidgetImpl for DragLayer {
        // GTK measures a widget again when its font changes, whether by a theme, the text size or
        // the screen. There is no other way to hear of all of them.
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let context = self.obj().pango_context();
            let font = context.font_description().map(|font| font.to_string());
            let font = Some((context.serial(), font));
            if *self.font.borrow() != font {
                self.font.replace(font);
                self.on_style.emit(&());
            }
            (0, 0, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(lifted) = self.lifted.borrow().as_ref() {
                self.obj().draw(snapshot, lifted);
            }
        }
    }
}

glib::wrapper! {
    /// Lies over the board and draws the cards under the pointer.
    pub struct DragLayer(ObjectSubclass<imp::DragLayer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for DragLayer {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl DragLayer {
    /// Called when the font may be another one. The layer is always there, so it hears of it.
    pub fn on_style(&self, f: impl Fn() + 'static) -> Subscription {
        self.imp().on_style.connect(move |()| f())
    }

    pub fn lift(&self, shared: &Rc<Shared>, facts: Facts, count: usize, grip: (f64, f64)) {
        let metrics = shared.measurer.metrics();
        let title = title_layout(self, &facts.title, metrics.text_width());
        let lines = u8::try_from(title.line_count()).unwrap_or(1);
        let height = metrics.height(lines, facts.has_details());
        // The copy may be narrower than the card, but the pointer stays on it.
        let grip = (grip.0.min(f64::from(metrics.card_width - metrics.pad_x)), grip.1);
        self.imp().lifted.replace(Some(imp::Lifted {
            shared: shared.clone(),
            facts,
            title,
            count,
            grip,
            size: (metrics.card_width as f32, height as f32),
        }));
        self.queue_draw();
    }

    pub fn move_to(&self, at: (f64, f64)) {
        self.imp().at.set(at);
        self.queue_draw();
    }

    pub fn card_height(&self) -> i32 {
        self.imp().lifted.borrow().as_ref().map_or(0, |lifted| lifted.size.1 as i32)
    }

    pub fn put_down(&self) {
        self.imp().lifted.replace(None);
        self.imp().caption.replace(None);
        self.queue_draw();
    }

    pub fn set_caption(&self, caption: Option<String>) {
        if *self.imp().caption.borrow() != caption {
            self.imp().caption.replace(caption);
            self.queue_draw();
        }
    }

    pub fn is_scrolling(&self) -> bool {
        self.imp().scrolling.get()
    }

    pub fn set_scrolling(&self, scrolling: bool) {
        self.imp().scrolling.set(scrolling);
    }

    fn corner(&self, lifted: &imp::Lifted) -> Point {
        let (at, grip) = (self.imp().at.get(), lifted.grip);
        Point::new((at.0 - grip.0).round() as f32, (at.1 - grip.1).round() as f32)
    }

    fn part(&self) -> Option<describe::Part> {
        let lifted = self.imp().lifted.borrow();
        let lifted = lifted.as_ref()?;
        let corner = self.corner(lifted);
        let mut state = format::count(lifted.count, "card");
        if let Some(caption) = self.imp().caption.borrow().as_ref() {
            state.push_str(&format!(", {caption}"));
        }
        Some(describe::Part {
            kind: "dragged",
            label: lifted.facts.title.clone(),
            state,
            bounds: Rect::new(corner.x(), corner.y(), lifted.size.0, lifted.size.1),
        })
    }

    fn draw(&self, snapshot: &gtk::Snapshot, lifted: &imp::Lifted) {
        let palette = Palette::current();
        let metrics = lifted.shared.measurer.metrics();
        let (width, height) = lifted.size;
        let rect = Rect::new(0.0, 0.0, width, height);
        let shape = gsk::RoundedRect::from_rect(rect, metrics.radius);
        let shade = RGBA::new(0.0, 0.0, 0.0, if palette.dark { 0.5 } else { 0.22 });
        snapshot.save();
        snapshot.translate(&self.corner(lifted));
        if lifted.count > 1 {
            // Another card below stands for all the others.
            let below = Rect::new(5.0, 5.0, width, height);
            paint::fill(snapshot, below, metrics.radius, palette.card_solid());
            let line = color::over(palette.line, palette.card_solid());
            paint::outline(snapshot, below, metrics.radius, 1.0, line);
        }
        snapshot.append_outset_shadow(&shape, &shade, 0.0, 6.0, 0.0, 18.0);
        let draw = Draw { snapshot, widget: self.upcast_ref(), shared: &lifted.shared, metrics };
        let look = Look { selected: true, ..Look::default() };
        draw.card(&lifted.facts, &lifted.title, (width, height), look, false);
        let text = &lifted.shared.text;
        if lifted.count > 1 {
            let layout = text.line(self, &lifted.count.to_string(), -1, TextStyle::SmallBold);
            let (text_width, text_height) = layout.pixel_size();
            let tall = text_height as f32 + 4.0;
            let wide = (text_width as f32 + 12.0).max(tall);
            let badge = Rect::new(width - wide + 7.0, -8.0, wide, tall);
            paint::fill(snapshot, badge, tall / 2.0, palette.accent);
            let x = badge.x() + (wide - text_width as f32) / 2.0;
            text.draw(snapshot, &layout, (x, badge.y() + tall / 2.0), palette.accent_fg);
        }
        if let Some(caption) = self.imp().caption.borrow().as_ref() {
            let layout = self.create_pango_layout(Some(caption));
            layout.set_width((width as i32 - 20) * pango::SCALE);
            layout.set_wrap(pango::WrapMode::WordChar);
            let attributes = pango::AttrList::new();
            attributes.insert(pango::AttrFloat::new_scale(0.92));
            layout.set_attributes(Some(&attributes));
            let tall = layout.pixel_size().1 as f32 + 12.0;
            let note = Rect::new(0.0, height + 6.0, width, tall);
            paint::fill(snapshot, note, 9.0, palette.card_solid());
            paint::outline(snapshot, note, 9.0, 1.0, color::alpha(palette.fg, 0.35));
            snapshot.save();
            snapshot.translate(&Point::new(10.0, note.y() + 6.0));
            snapshot.append_layout(&layout, &palette.fg);
            snapshot.restore();
        }
        snapshot.restore();
    }
}
