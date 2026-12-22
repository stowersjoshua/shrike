//! Avatar and status swatch as widgets, for lists and labels.

use std::cell::RefCell;

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use model::{Color, Contact};

use crate::{describe, paint};

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Avatars {
        pub people: RefCell<Vec<Contact>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Avatars {
        const NAME: &'static str = "UiKitAvatars";
        type Type = super::Avatars;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("avatars");
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Avatars {}

    impl WidgetImpl for Avatars {
        fn measure(&self, orientation: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = paint::AVATAR as i32;
            let shown = self.people.borrow().len().min(super::Avatars::MAX) as i32;
            let length = match orientation {
                gtk::Orientation::Horizontal if shown == 0 => 0,
                gtk::Orientation::Horizontal => size + (shown - 1) * super::Avatars::STEP as i32,
                _ => size,
            };
            (length, length, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let people = self.people.borrow();
            let widget = self.obj();
            let y = ((widget.height() as f32 - paint::AVATAR) / 2.0).round();
            let context = widget.pango_context();
            // Back to front, so that the first person is on top.
            for (at, contact) in people.iter().take(super::Avatars::MAX).enumerate().rev() {
                let at = (at as f32 * super::Avatars::STEP, y);
                paint::avatar(snapshot, &context, at, paint::AVATAR, contact);
            }
        }
    }

    #[derive(Debug, Default)]
    pub struct Swatch {
        pub color: RefCell<Option<Color>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Swatch {
        const NAME: &'static str = "UiKitSwatch";
        type Type = super::Swatch;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("swatch");
            class.set_accessible_role(gtk::AccessibleRole::Presentation);
        }
    }

    impl ObjectImpl for Swatch {}

    impl WidgetImpl for Swatch {
        fn measure(&self, _: gtk::Orientation, _: i32) -> (i32, i32, i32, i32) {
            let size = paint::SWATCH as i32;
            (size, size, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(color) = *self.color.borrow() {
                let widget = self.obj();
                let x = (widget.width() as f32 - paint::SWATCH) / 2.0;
                let y = (widget.height() as f32 - paint::SWATCH) / 2.0;
                paint::swatch(snapshot, x.round(), y.round(), color);
            }
        }
    }
}

glib::wrapper! {
    /// One or more people as overlapping round avatars. Hidden while there is nobody.
    pub struct Avatars(ObjectSubclass<imp::Avatars>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Avatars {
    /// More people than this are only named in the accessible label.
    pub const MAX: usize = 3;
    const STEP: f32 = 14.0;

    pub fn new() -> Self {
        glib::Object::builder().property("valign", gtk::Align::Center).build()
    }

    pub fn for_contact(contact: &Contact) -> Self {
        let this = Self::new();
        this.set_people(vec![contact.clone()]);
        this
    }

    pub fn set_people(&self, people: Vec<Contact>) {
        if *self.imp().people.borrow() == people {
            return;
        }
        let names: Vec<_> = people.iter().map(|person| person.name.as_str()).collect();
        describe::set_label(self, &names.join(", "));
        self.set_visible(!people.is_empty());
        self.imp().people.replace(people);
        self.queue_resize();
        self.queue_draw();
    }
}

impl Default for Avatars {
    fn default() -> Self {
        Self::new()
    }
}

glib::wrapper! {
    /// The small coloured square of a status. Decoration only: put the name next to it.
    pub struct Swatch(ObjectSubclass<imp::Swatch>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Swatch {
    pub fn new(color: Color) -> Self {
        let this: Self = glib::Object::builder().property("valign", gtk::Align::Center).build();
        this.set_color(color);
        this
    }

    pub fn set_color(&self, color: Color) {
        if self.imp().color.replace(Some(color)) != Some(color) {
            self.queue_draw();
        }
    }
}

/// What stands in front of a name in lists and pickers.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mark {
    #[default]
    None,
    Person(Contact),
    Status(Color),
    Icon(&'static str),
}

/// Shows any [`Mark`] in a fixed width, so that the names line up. Made for recycled rows.
#[derive(Clone, Debug)]
pub struct MarkSlot {
    root: gtk::Box,
    avatar: Avatars,
    swatch: Swatch,
    icon: gtk::Image,
}

impl MarkSlot {
    pub fn new() -> Self {
        let root = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["mark"])
            // Or the icon inside, which fills this, makes this fill the row.
            .hexpand(false)
            .build();
        let avatar = Avatars::new();
        let swatch = Swatch::new(Color::NEUTRAL);
        let icon = gtk::Image::builder().pixel_size(16).css_classes(["dim-icon"]).build();
        for child in [avatar.upcast_ref::<gtk::Widget>(), swatch.upcast_ref(), icon.upcast_ref()] {
            child.set_hexpand(true);
            child.set_halign(gtk::Align::Center);
            child.set_visible(false);
            root.append(child);
        }
        Self { root, avatar, swatch, icon }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn set(&self, mark: &Mark) {
        self.swatch.set_visible(matches!(mark, Mark::Status(_)));
        self.icon.set_visible(matches!(mark, Mark::Icon(_)));
        self.root.set_visible(*mark != Mark::None);
        match mark {
            Mark::Person(contact) => self.avatar.set_people(vec![contact.clone()]),
            Mark::Status(color) => self.swatch.set_color(*color),
            Mark::Icon(name) => self.icon.set_icon_name(Some(name)),
            Mark::None => {}
        }
        self.avatar.set_visible(matches!(mark, Mark::Person(_)));
    }
}

impl Default for MarkSlot {
    fn default() -> Self {
        Self::new()
    }
}
