//! Titles of columns and lanes.

use std::cell::RefCell;

use gtk::graphene::Point;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, gsk, pango};
use model::Catalog;
use model::query::{Key, Label};
use ui_kit::{Mark, MarkSlot, Palette, describe, format, icon_button};

/// What stands in front of the title of a column or lane.
fn mark(label: &Label, catalog: &Catalog) -> Mark {
    match (&label.key, label.color) {
        (Key::Person(id), _) => {
            catalog.contacts.get(id).map_or(Mark::None, |person| Mark::Person(person.clone()))
        }
        (_, Some(color)) => Mark::Status(color),
        _ => Mark::None,
    }
}

/// Swatch, title, count, and buttons to collapse the column and to add a task.
#[derive(Clone, Debug)]
pub struct ColumnHeading {
    pub root: gtk::Box,
    pub collapse: gtk::Button,
    pub add: gtk::Button,
    count: gtk::Label,
}

impl ColumnHeading {
    pub fn new(label: &Label, catalog: &Catalog) -> Self {
        let root = gtk::Box::builder().css_classes(["board-heading"]).build();
        let mark = mark(label, catalog);
        if mark != Mark::None {
            let slot = MarkSlot::new();
            slot.set(&mark);
            root.append(slot.widget());
        }
        if matches!(mark, Mark::Person(_)) {
            root.add_css_class("person");
        }
        let title = gtk::Label::builder()
            .label(&label.title)
            .ellipsize(pango::EllipsizeMode::End)
            .xalign(0.0)
            .css_classes(["title"])
            .build();
        // Only a title that does not fit needs one, but GTK cannot tell in advance.
        title.set_tooltip_text(Some(&label.title));
        let count = gtk::Label::builder().css_classes(["dimmed", "count"]).build();
        root.append(&title);
        root.append(&count);
        root.append(&gtk::Box::builder().hexpand(true).build());
        let collapse = icon_button("pan-start-symbolic", &format!("Collapse {}", label.title));
        collapse.add_css_class("collapse");
        let add = icon_button("list-add-symbolic", &format!("New task in {}", label.title));
        root.append(&collapse);
        root.append(&add);
        Self { root, collapse, add, count }
    }

    pub fn set_count(&self, count: usize) {
        self.count.set_text(&count.to_string());
    }
}

/// A collapsed column: a narrow strip with the title from top to bottom.
#[derive(Clone, Debug)]
pub struct Strip {
    pub root: gtk::Button,
    title: String,
    count: gtk::Label,
}

impl Strip {
    /// `short` leaves out the title. Above lanes there is no room for it; the tooltip has it.
    pub fn new(label: &Label, catalog: &Catalog, short: bool) -> Self {
        let content = gtk::Box::new(gtk::Orientation::Vertical, if short { 0 } else { 6 });
        let mark = mark(label, catalog);
        if mark != Mark::None {
            let slot = MarkSlot::new();
            slot.set(&mark);
            content.append(slot.widget());
        }
        let count = gtk::Label::builder().css_classes(["dimmed", "count"]).build();
        content.append(&count);
        let root = gtk::Button::builder().child(&content).css_classes(["board-strip"]).build();
        if short {
            root.add_css_class("short");
        } else {
            content.append(&Upright::new(&label.title));
        }
        root.set_tooltip_text(Some(&format!("Show {}", label.title)));
        Self { root, title: label.title.clone(), count }
    }

    pub fn set_count(&self, count: usize) {
        self.count.set_text(&count.to_string());
        let tasks = format::count(count, "task");
        describe::set_label(&self.root, &format!("Show {}, {tasks}", self.title));
    }
}

/// The title above a lane. A click opens or closes the lane.
#[derive(Clone, Debug)]
pub struct LaneHeading {
    pub root: Sticky,
    pub toggle: gtk::Button,
    title: String,
    open: bool,
    count: gtk::Label,
}

impl LaneHeading {
    pub fn new(label: &Label, open: bool, catalog: &Catalog, along: &gtk::Adjustment) -> Self {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        let icon = if open { "pan-down-symbolic" } else { "pan-end-symbolic" };
        content.append(&gtk::Image::from_icon_name(icon));
        let mark = mark(label, catalog);
        if mark != Mark::None {
            let slot = MarkSlot::new();
            slot.set(&mark);
            content.append(slot.widget());
        }
        let title = gtk::Label::builder()
            .label(&label.title)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["title"])
            .build();
        content.append(&title);
        let count = gtk::Label::builder().css_classes(["dimmed", "count"]).build();
        content.append(&count);
        let toggle =
            gtk::Button::builder().child(&content).css_classes(["flat", "board-lane"]).build();
        let root = Sticky::new(&toggle, along);
        Self { root, toggle, title: label.title.clone(), open, count }
    }

    pub fn set_count(&self, count: usize) {
        self.count.set_text(&count.to_string());
        let action = if self.open { "Collapse" } else { "Show" };
        let tasks = format::count(count, "task");
        describe::set_label(&self.toggle, &format!("{action} {}, {tasks}", self.title));
    }
}

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Upright {
        pub text: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Upright {
        const NAME: &'static str = "UiBoardUpright";
        type Type = super::Upright;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("board-upright");
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for Upright {}

    impl WidgetImpl for Upright {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let (length, height) =
                self.obj().create_pango_layout(Some(&self.text.borrow())).pixel_size();
            match orientation {
                gtk::Orientation::Horizontal => (height, height, -1, -1),
                _ => (0, length, -1, -1),
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let layout = widget.create_pango_layout(Some(&self.text.borrow()));
            layout.set_width(widget.height() * pango::SCALE);
            layout.set_ellipsize(pango::EllipsizeMode::End);
            let height = layout.pixel_size().1;
            snapshot.save();
            snapshot.translate(&Point::new(((widget.width() + height) / 2) as f32, 0.0));
            snapshot.rotate(90.0);
            snapshot.append_layout(&layout, &Palette::current().fg);
            snapshot.restore();
        }
    }

    #[derive(Debug, Default)]
    pub struct Sticky {
        pub child: RefCell<Option<gtk::Widget>>,
        pub along: RefCell<Option<gtk::Adjustment>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sticky {
        const NAME: &'static str = "UiBoardSticky";
        type Type = super::Sticky;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Sticky {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Sticky {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            match (orientation, self.child.borrow().as_ref()) {
                (gtk::Orientation::Vertical, Some(child)) => child.measure(orientation, -1),
                // It uses the width that is there and never asks for more.
                _ => (0, 0, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _: i32) {
            let (child, along) = (self.child.borrow(), self.along.borrow());
            let (Some(child), Some(along)) = (child.as_ref(), along.as_ref()) else { return };
            let (least, natural, ..) = child.measure(gtk::Orientation::Horizontal, -1);
            let seen = (along.page_size() as i32).min(width);
            let place = gsk::Transform::new().translate(&Point::new(along.value() as f32, 0.0));
            child.allocate(natural.min(seen).max(least), height, -1, Some(place));
        }
    }
}

glib::wrapper! {
    /// Text that reads from top to bottom.
    pub struct Upright(ObjectSubclass<imp::Upright>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Upright {
    fn new(text: &str) -> Self {
        let this: Self = glib::Object::new();
        this.imp().text.replace(text.to_owned());
        this
    }
}

glib::wrapper! {
    /// Keeps its child at the left edge of the window while the board scrolls sideways.
    pub struct Sticky(ObjectSubclass<imp::Sticky>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Sticky {
    fn new(child: &impl IsA<gtk::Widget>, along: &gtk::Adjustment) -> Self {
        let this: Self = glib::Object::new();
        child.set_parent(&this);
        this.imp().child.replace(Some(child.clone().upcast()));
        this.imp().along.replace(Some(along.clone()));
        let weak = this.downgrade();
        let handler = along.connect_value_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.queue_allocate();
            }
        });
        let handler = RefCell::new(Some(handler));
        let along = along.clone();
        this.connect_destroy(move |_| {
            if let Some(handler) = handler.take() {
                along.disconnect(handler);
            }
        });
        this
    }
}
