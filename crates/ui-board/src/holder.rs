//! Holds the page of a board, or what is shown instead of it.
//!
//! A scrolled window says how much of its child can be seen only after it has given the child its
//! place. Cells that need more cards then ask for their place again, which GTK does in a second
//! round. `AdwBreakpointBin` takes a picture of the window before that round, and shows it for one
//! frame; cells that still wait would be missing in it. So this does the second round at once.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Holder;

    #[glib::object_subclass]
    impl ObjectSubclass for Holder {
        const NAME: &'static str = "UiBoardHolder";
        type Type = super::Holder;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_accessible_role(gtk::AccessibleRole::Generic);
        }
    }

    impl ObjectImpl for Holder {
        fn dispose(&self) {
            self.obj().set_child(None::<&gtk::Widget>);
        }
    }

    impl WidgetImpl for Holder {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            self.obj()
                .first_child()
                .map_or(gtk::SizeRequestMode::ConstantSize, |c| c.request_mode())
        }

        fn measure(&self, orientation: gtk::Orientation, other: i32) -> (i32, i32, i32, i32) {
            self.obj().first_child().map_or((0, 0, -1, -1), |c| c.measure(orientation, other))
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.obj().first_child() {
                child.allocate(width, height, baseline, None);
                // Costs nothing if no cell asked again.
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

glib::wrapper! {
    pub struct Holder(ObjectSubclass<imp::Holder>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Holder {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Holder {
    pub fn set_child(&self, child: Option<&impl IsA<gtk::Widget>>) {
        if let Some(old) = self.first_child() {
            old.unparent();
        }
        if let Some(child) = child {
            child.set_parent(self);
        }
    }
}
