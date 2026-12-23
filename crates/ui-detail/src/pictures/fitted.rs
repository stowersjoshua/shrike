//! A picture as wide as its place allows, and never larger than it is.

use std::cell::{Cell, OnceCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};
use ui_kit::Picture;

/// The corners.
const RADIUS: f32 = 5.0;
/// It does not get narrower than this.
const NARROWEST: i32 = 24;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Fitted {
        pub(super) picture: OnceCell<Picture>,
        /// In its real size, or as the text wants it.
        pub(super) width: Cell<i32>,
        /// Of a line that is much longer than wide, not all can be seen.
        pub(super) tallest: Cell<i32>,
        /// Set if the place does not say how wide it is.
        pub(super) is_fixed: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Fitted {
        const NAME: &'static str = "DetailFitted";
        type Type = super::Fitted;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Fitted {}

    impl WidgetImpl for Fitted {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let width = self.width.get();
            let (least, most) = match orientation {
                gtk::Orientation::Horizontal if self.is_fixed.get() => (width, width),
                gtk::Orientation::Horizontal => (width.min(NARROWEST), width),
                _ => {
                    let height = |width: i32| self.height(width as f32).ceil() as i32;
                    match for_size {
                        // For any width: the narrowest is the lowest.
                        ..0 if !self.is_fixed.get() => {
                            (height(width.min(NARROWEST)), height(width))
                        }
                        ..0 => (height(width), height(width)),
                        _ => (height(width.min(for_size)), height(width.min(for_size))),
                    }
                }
            };
            (least, most, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(picture) = self.picture.get() else { return };
            let width = self.obj().width().min(self.width.get()) as f32;
            let area = graphene::Rect::new(0.0, 0.0, width, self.height(width));
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(area, RADIUS));
            if picture.is_transparent {
                // Whoever put it into the text saw it on white.
                snapshot.append_color(&gdk::RGBA::WHITE, &area);
            }
            snapshot.append_scaled_texture(&picture.texture, gsk::ScalingFilter::Trilinear, &area);
            snapshot.pop();
        }
    }

    impl Fitted {
        fn height(&self, width: f32) -> f32 {
            let part = |picture: &Picture| {
                picture.texture.height() as f32 / picture.texture.width().max(1) as f32
            };
            let height = width * self.picture.get().map_or(0.0, part);
            height.min(self.tallest.get() as f32).max(1.0)
        }
    }
}

glib::wrapper! {
    pub struct Fitted(ObjectSubclass<imp::Fitted>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Fitted {
    /// `width` is what the text says about it. It can make the picture smaller only, and so does
    /// `tallest`.
    pub(super) fn new(picture: &Picture, width: Option<i32>, tallest: i32) -> Self {
        let this: Self = glib::Object::new();
        let (own, height) = (picture.texture.width(), picture.texture.height().max(1));
        let width = width.filter(|width| (1..own).contains(width)).unwrap_or(own);
        let high = i64::from(own) * i64::from(tallest) / i64::from(height);
        this.imp().tallest.set(tallest);
        this.imp().width.set(width.min(i32::try_from(high).unwrap_or(i32::MAX)).max(1));
        let _ = this.imp().picture.set(picture.clone());
        this
    }

    /// For a place that gives every child the least it asks for.
    pub(super) fn set_widest(&self, widest: i32) {
        let width = &self.imp().width;
        width.set(width.get().min(widest));
        self.imp().is_fixed.set(true);
        self.queue_resize();
    }
}
