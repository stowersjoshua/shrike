//! How long the table takes with 5,000 tasks. Run it in release mode on a quiet machine:
//!
//! ```sh
//! ./dev/run cargo nextest run --release -p ui-table --run-ignored only --no-capture
//! ```
#![expect(clippy::expect_used, reason = "helpers of tests may fail the test")]

#[expect(dead_code, reason = "the other tests use the rest")]
mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use demo::known::{folders, people};
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;
use model::{Edit, Property, Scope, Sort, Test};
use support::{Stage, in_compositor, settle, visit, wait_until};
use ui_kit::ViewKind;

mod gauge {
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    /// Knows how long its children take to say what they look like.
    #[derive(Debug, Default)]
    pub struct Imp {
        pub drawing: Cell<Duration>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Imp {
        const NAME: &'static str = "SpeedGauge";
        type Type = Gauge;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_layout_manager_type::<gtk::BinLayout>();
        }
    }

    impl ObjectImpl for Imp {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Imp {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let start = Instant::now();
            self.parent_snapshot(snapshot);
            self.drawing.set(start.elapsed());
        }
    }

    glib::wrapper! {
        pub struct Gauge(ObjectSubclass<Imp>)
            @extends gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl Gauge {
        /// Puts itself between a window and its content.
        pub fn insert(window: &gtk::Window) -> Self {
            let this: Self = glib::Object::new();
            let content = window.child().expect("a window with content");
            window.set_child(None::<&gtk::Widget>);
            content.set_parent(&this);
            window.set_child(Some(&this));
            this
        }
    }
}

/// The time every frame takes, without the waiting in between: what the program does (layout and
/// describing the picture), and that together with painting it, here without a graphics card.
struct Frames {
    times: Rc<RefCell<Vec<(Duration, Duration)>>>,
}

impl Frames {
    fn new(window: &gtk::Window) -> Self {
        let gauge = gauge::Gauge::insert(window);
        let clock = window.frame_clock().expect("the window is open");
        let times = Rc::new(RefCell::new(Vec::new()));
        let begin = Rc::new(Cell::new(None));
        let layout = Rc::new(Cell::new(Duration::ZERO));
        let begun = begin.clone();
        // Also counts the animations and scrolling, which come before the layout.
        clock.connect_before_paint(move |_| begun.set(Some(Instant::now())));
        let (begun, measured) = (begin.clone(), layout.clone());
        // Runs after the handler of GTK, which is older.
        clock.connect_layout(move |_| {
            measured.set(begun.get().map_or(Duration::ZERO, |begin: Instant| begin.elapsed()));
        });
        let done = times.clone();
        clock.connect_after_paint(move |_| {
            if let Some(begin) = begin.take() {
                let own = layout.take() + gauge.imp().drawing.take();
                done.borrow_mut().push((own, begin.elapsed()));
            }
        });
        Self { times }
    }

    /// The median, the 95th percentile and the longest since the last call, in milliseconds.
    fn report(&self) -> String {
        let times = self.times.take();
        let line = |mut times: Vec<Duration>| {
            times.sort_unstable();
            let at = |part: f64| {
                let last = times.len().saturating_sub(1) as f64;
                times.get((last * part) as usize).map_or(0.0, |time| time.as_secs_f64() * 1000.0)
            };
            format!("{:.2} / {:.2} / {:.2} ms", at(0.5), at(0.95), at(1.0))
        };
        let own = line(times.iter().map(|(own, _)| *own).collect());
        format!("{own}, with painting {}", line(times.iter().map(|(_, all)| *all).collect()))
    }

    /// Scrolls by the same distance in every frame.
    fn scroll(&self, stage: &Stage, step: f64) -> String {
        let scroller = stage.scroller();
        scroller.set_value(0.0);
        settle();
        self.times.take();
        let end = scroller.upper() - scroller.page_size();
        let left = Rc::new(Cell::new(240));
        let (countdown, forward) = (left.clone(), Cell::new(true));
        stage.window.add_tick_callback(move |_, _| {
            let next = scroller.value() + if forward.get() { step } else { -step };
            if next > end || next < 0.0 {
                forward.set(!forward.get());
            }
            scroller.set_value(next.clamp(0.0, end));
            countdown.set(countdown.get() - 1);
            if countdown.get() == 0 {
                return gtk::glib::ControlFlow::Break;
            }
            gtk::glib::ControlFlow::Continue
        });
        wait_until("everything is scrolled", || left.get() == 0);
        self.report()
    }
}

/// Runs something and waits until its result is on screen.
fn timed(frames: &Frames, change: impl FnOnce()) -> String {
    settle();
    frames.times.take();
    let start = Instant::now();
    change();
    let called = start.elapsed();
    wait_until("it is drawn", || !frames.times.borrow().is_empty());
    let shown = start.elapsed();
    settle();
    let ms = |time: Duration| time.as_secs_f64() * 1000.0;
    format!("on screen after {:.1} ms ({:.1} ms before the frame)", ms(shown), ms(called))
}

fn memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("this is Linux");
    let line = status.lines().find(|line| line.starts_with("VmRSS")).expect("a size");
    line.split_whitespace().nth(1).and_then(|size| size.parse().ok()).expect("a number")
}

#[test]
#[ignore = "only meaningful in release mode on a quiet machine"]
fn five_thousand_tasks() {
    in_compositor("five_thousand_tasks", || {
        // Not the cost of the first text ever drawn, which the rest of the application pays.
        let stage = Stage::new(ViewKind::Table, 5000);
        stage.open(Scope::Folder(folders::HARBOR_DRONE));
        let frames = Frames::new(&stage.window);
        let before = memory();
        let open = timed(&frames, || {
            let scope = Scope::Folder(folders::GENERATED);
            stage.cx.data.set_scope(scope);
            stage.view.set_scope(scope);
            wait_until("the tasks are there", || stage.cx.data.load() == ui_kit::Load::Ready);
        });
        let tasks = stage.cx.data.tasks().tasks.len();
        println!("> {tasks} tasks, {} columns", stage.cx.options.get().columns.len());
        println!("> open (with loading): {open}");
        println!("> memory for the tasks and the view: {} MiB", (memory() - before) / 1024);
        let mut widgets = 0;
        visit(stage.window.upcast_ref(), &mut |_| widgets += 1);
        println!("> scrolling: median / 95 % / longest");
        println!("> widgets in the window: {widgets}");

        for step in [8.0, 60.0, 300.0, 40000.0] {
            println!("> scroll {step} px a frame: {}", frames.scroll(&stage, step));
        }

        let options = &stage.cx.options;
        let sort = Sort::By { property: Property::Due, descending: false };
        let sorted = timed(&frames, || options.update(|settings| settings.sort = sort));
        println!("> sort by due date: {sorted}");
        let group = Some(Property::Status);
        let grouped = timed(&frames, || options.update(|settings| settings.group = group));
        println!("> group by status: {grouped}");
        println!("> collapse all: {}", timed(&frames, || run(&stage, "collapse-all")));
        println!("> expand all: {}", timed(&frames, || run(&stage, "expand-all")));
        let filtered = timed(&frames, || {
            options.update(|settings| {
                let test = Test::AssignedTo(vec![people::RAVI]);
                settings.filter.conditions.push(model::Condition { negate: false, test });
            });
        });
        println!("> filter: {filtered}");
        options.update(|settings| settings.filter.conditions.clear());
        println!("> select all: {}", timed(&frames, || run(&stage, "select-all")));
        println!("> select nothing: {}", timed(&frames, || stage.cx.selection.clear()));
        let id = stage.cx.data.tasks().tasks[2500].id;
        let edited = timed(&frames, || {
            let change = Edit::SetTitle(id, "Changed elsewhere".into());
            stage.backend.colleague(people::THEO, &change).expect("allowed");
        });
        println!("> a change from elsewhere: {edited}");
    });
}

/// Without the pause of `Stage::run`.
fn run(stage: &Stage, command: &str) {
    let commands = stage.view.commands();
    commands.iter().find(|known| known.id == command).expect("a command").run();
}
