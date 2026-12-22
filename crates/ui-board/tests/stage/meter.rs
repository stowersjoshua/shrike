//! Measures how long its child takes to lay out and to describe its picture. What comes after
//! that, turning the description into pixels, is done by the graphics card for a user but by the
//! processor in a test, and would hide the rest.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub struct Meter {
        pub layout: Cell<Duration>,
        /// Per frame.
        pub spent: RefCell<Vec<Duration>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Meter {
        const NAME: &'static str = "BoardTestMeter";
        type Type = super::Meter;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Meter {
        fn dispose(&self) {
            if let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Meter {
        fn measure(&self, orientation: gtk::Orientation, other: i32) -> (i32, i32, i32, i32) {
            let child = self.obj().first_child().expect("a child");
            let started = Instant::now();
            let size = child.measure(orientation, other);
            self.layout.set(self.layout.get() + started.elapsed());
            size
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let child = self.obj().first_child().expect("a child");
            let started = Instant::now();
            child.allocate(width, height, baseline, None);
            self.layout.set(self.layout.get() + started.elapsed());
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let child = self.obj().first_child().expect("a child");
            let started = Instant::now();
            self.obj().snapshot_child(&child, snapshot);
            let spent = started.elapsed() + self.layout.take();
            self.spent.borrow_mut().push(spent);
        }
    }
}

glib::wrapper! {
    pub struct Meter(ObjectSubclass<imp::Meter>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Meter {
    pub fn new(child: &gtk::Widget) -> Self {
        let this: Self = glib::Object::new();
        child.set_parent(&this);
        this
    }

    /// How many frames were measured since the last [`Self::take`].
    pub fn frames(&self) -> usize {
        self.imp().spent.borrow().len()
    }

    /// Milliseconds per frame since the last call, sorted.
    pub fn take(&self) -> Vec<f64> {
        let spent = self.imp().spent.take();
        let mut spent: Vec<f64> = spent.iter().map(|time| time.as_secs_f64() * 1e3).collect();
        spent.sort_by(f64::total_cmp);
        spent
    }
}
