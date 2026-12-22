//! Puts the real view on the screen of a compositor without a monitor.
//!
//! GTK works in one thread of a process only and needs a display from the start, so each test
//! starts itself again inside `cage`. Input goes to the same methods that the event controllers
//! call; the golden scenes cover the way from a real pointer to those.

use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use adw::prelude::*;
use demo::known::folders;
use demo::{DataSet, DemoBackend, Options};
use gtk::{gdk, glib};
use model::{FolderId, Schedule, Scope, TaskId};
use ui_kit::{
    Clock, Edits, LiveData, NoNavigation, Prefs, Selection, Toasts, View, ViewContext, ViewOptions,
};

use crate::canvas::Layer;
use crate::view::Gantt;

const INSIDE: &str = "GANTT_TEST_ON_STAGE";
/// Printed at the end, because the exit code of the compositor is its own.
const PASSED: &str = "passed on stage";

/// Runs a test with a display.
pub fn on_stage<F: FnOnce()>(test: F) {
    start(test, false);
}

/// Runs a test with a display and a bus for screen readers, both of its own.
pub fn on_stage_with_readers<F: FnOnce()>(test: F) {
    start(test, true);
}

fn start<F: FnOnce()>(test: F, readers: bool) {
    if std::env::var_os(INSIDE).is_some() {
        adw::init().expect("a display");
        ui_kit::init();
        test();
        println!("{PASSED}");
        return;
    }
    let name = std::any::type_name_of_val(&test);
    let name = name.split_once("::").map_or(name, |(_, rest)| rest);
    let name = name.trim_end_matches("::{{closure}}");
    // Short, because the path of a socket may not have more than 108 bytes.
    static STAGES: AtomicUsize = AtomicUsize::new(0);
    let number = STAGES.fetch_add(1, Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("gantt-{}-{number}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&home, private).unwrap();
    let mut stage = Command::new("timeout");
    stage.arg("100");
    if readers {
        stage.args(["dbus-run-session", "--"]);
    }
    stage
        .args(["cage", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--include-ignored", "--nocapture"])
        .env(INSIDE, "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XDG_RUNTIME_DIR", &home)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GSK_RENDERER", "cairo");
    if readers {
        stage.env("GTK_A11Y", "atspi");
    } else {
        // Without a bus for assistive technology, GTK would crash on an announcement.
        stage.env("GTK_A11Y", "none").env("DBUS_SESSION_BUS_ADDRESS", "disabled:");
    }
    let output = stage.output().expect("run this with ./dev/run, which has the compositor");
    std::fs::remove_dir_all(&home).unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let wrong = String::from_utf8_lossy(&output.stderr);
    println!("{said}");
    assert!(said.contains(PASSED), "{name} failed on stage:\n{wrong}");
}

/// The view in a window, with the demo plan.
pub struct Stage {
    pub gantt: Rc<Gantt>,
    pub backend: DemoBackend,
    pub window: adw::Window,
}

impl Stage {
    /// The project of the mockups.
    pub fn new() -> Self {
        Self::with(DemoBackend::new(), folders::HARBOR_DRONE)
    }

    /// `count` generated tasks.
    pub fn generated(count: usize) -> Self {
        let clock = demo::Clock::fixed();
        let data = DataSet::with_generated(&clock, count);
        Self::with(DemoBackend::with(data, clock, Options::default()), folders::GENERATED)
    }

    pub fn with(backend: DemoBackend, folder: FolderId) -> Self {
        Self::prepared(backend, folder, |_| {})
    }

    /// `prepare` is called when the view knows its folder, but has no tasks yet.
    pub fn prepared(backend: DemoBackend, folder: FolderId, prepare: impl FnOnce(&Gantt)) -> Self {
        let clock = Clock::fixed(backend.clock().now());
        let data = LiveData::new(Arc::new(backend.clone()), clock);
        let overlay = adw::ToastOverlay::new();
        let context = ViewContext {
            edits: Edits::new(data.backend().clone(), Toasts::new(&overlay)),
            data: data.clone(),
            selection: Selection::new(),
            options: ViewOptions::default(),
            prefs: Prefs::new(ui_kit::Preferences::default()),
            navigate: Rc::new(NoNavigation),
        };
        let gantt = Gantt::new(context);
        overlay.set_child(Some(&gantt.widget()));
        let window = adw::Window::builder().content(&overlay).build();
        window.present();
        data.set_scope(Scope::Folder(folder));
        gantt.set_scope(Scope::Folder(folder));
        prepare(&gantt);
        gantt.set_visible(true);
        let this = Self { gantt, backend, window };
        this.until("the plan is on screen", |s| {
            let chart = s.gantt.chart.borrow();
            chart.frame.width > 0.0 && !chart.rows.is_empty()
        });
        this.rest();
        this
    }

    /// Handles events until something is true.
    pub fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < Duration::from_secs(10), "waited in vain until {what}");
            self.wait(5);
        }
    }

    /// Handles events until nothing is drawn anymore.
    pub fn rest(&self) {
        loop {
            let before = self.gantt.drawn.get();
            self.wait(60);
            if self.gantt.drawn.get() == before {
                return;
            }
        }
    }

    pub fn wait(&self, milliseconds: u64) {
        let context = glib::MainContext::default();
        let over = Rc::new(std::cell::Cell::new(false));
        let set = over.clone();
        glib::timeout_add_local_once(Duration::from_millis(milliseconds), move || set.set(true));
        while !over.get() {
            context.iteration(true);
        }
    }

    /// Which layers something causes to be drawn again.
    pub fn redrawn(&self, cause: impl FnOnce()) -> Vec<Layer> {
        self.rest();
        let before = self.gantt.drawn.get();
        cause();
        self.rest();
        let after = self.gantt.drawn.get();
        Layer::ALL.into_iter().filter(|l| after[*l as usize] != before[*l as usize]).collect()
    }

    /// The middle of a bar on the canvas.
    pub fn bar(&self, task: TaskId) -> (f64, f64) {
        let bar = self.gantt.chart.borrow().bar_of(task).expect("the bar is in view");
        (bar.x + bar.width / 2.0, bar.y + bar.height / 2.0)
    }

    pub fn day(&self) -> f64 {
        self.gantt.chart.borrow().scale.pixels_per_day()
    }

    pub fn hover(&self, (x, y): (f64, f64)) {
        self.gantt.moved(x, y, gdk::ModifierType::empty());
    }

    pub fn press(&self, at: (f64, f64)) {
        self.hover(at);
        self.gantt.pressed(at.0, at.1, gdk::ModifierType::empty());
    }

    pub fn release(&self, (x, y): (f64, f64)) {
        self.gantt.released(x, y, gdk::ModifierType::empty());
    }

    /// Runs a command as an entry of a menu would.
    pub fn run(&self, id: &str) {
        let commands = self.gantt.commands();
        let command = commands.iter().find(|command| command.id == id).expect("a command");
        assert!(command.is_enabled(), "{id} is not possible");
        command.run();
    }

    /// The popover that is open on the chart.
    pub fn popover(&self) -> Option<gtk::Popover> {
        let last = self.gantt.canvas.last_child().and_downcast::<gtk::Popover>();
        last.filter(|popover| popover.is_visible())
    }

    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        self.gantt.key(key, state)
    }

    /// Dates of a task in the plan that is drawn.
    pub fn schedule(&self, task: TaskId) -> Schedule {
        self.gantt.chart.borrow().plan.task(task).expect("the task is in the plan").schedule
    }

    /// Dates of a bar as drawn, with a change that is not stored yet.
    pub fn drawn_at(&self, task: TaskId) -> f64 {
        let chart = self.gantt.chart.borrow();
        let scene = chart.live();
        let bar = scene.bars.iter().find(|bar| bar.task() == Some(task));
        chart.scale.day_at(bar.expect("the bar is drawn").rect.x).round()
    }
}
