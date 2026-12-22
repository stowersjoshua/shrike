//! Runs a view in a window of its own, in a headless compositor.
#![expect(clippy::expect_used, clippy::panic, reason = "helpers of tests may fail the test")]
#![expect(clippy::print_stdout, reason = "passes on what a test reports")]

use std::cell::Cell;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use demo::{DataSet, DemoBackend};
use gtk::glib;
use gtk::prelude::*;
use model::{Backend, FolderId, Scope, TaskId, ViewSettings};
use ui_kit::{
    Clock, Edits, LiveData, NoNavigation, Prefs, Selection, Toasts, View, ViewContext, ViewKind,
    ViewOptions, describe,
};

const INSIDE: &str = "UI_TABLE_TEST_INSIDE";

/// Runs the body of the calling test in a compositor by starting this test program once more.
pub fn in_compositor(test: &str, body: impl FnOnce()) {
    if std::env::var_os(INSIDE).is_some() {
        gtk::init().expect("a display");
        adw::init().expect("libadwaita");
        ui_kit::init();
        body();
        return;
    }
    // Short, because the path of a socket may not have more than 108 bytes, and names of tests are long.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("table-{}-{number}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a folder");
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&home, private).expect("permissions");
    let output = Command::new("timeout")
        .args(["120", "cage", "--"])
        .arg(std::env::current_exe().expect("this program"))
        .args(["--exact", test, "--nocapture", "--include-ignored", "--test-threads=1"])
        .env(INSIDE, "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XDG_RUNTIME_DIR", &home)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GSK_RENDERER", "cairo")
        .env("GTK_A11Y", "none")
        .stdin(Stdio::null())
        .output()
        .expect("run this with ./dev/run, which has the compositor");
    std::fs::remove_dir_all(&home).expect("the folder is ours");
    let (out, log) =
        (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    // The compositor does not always pass on how its program ended.
    assert!(out.contains("test result: ok. 1 passed"), "{out}\n{log}");
    for line in out.lines().filter_map(|line| line.strip_prefix("> ")) {
        println!("{line}");
    }
    let bad = log.lines().filter(|line| line.contains("CRITICAL") || line.contains("Trying to"));
    assert_eq!(bad.collect::<Vec<_>>(), Vec::<&str>::new());
}

/// A view in a window.
pub struct Stage {
    pub backend: DemoBackend,
    pub cx: ViewContext,
    pub view: Rc<dyn View>,
    pub window: gtk::Window,
}

impl Stage {
    pub fn new(kind: ViewKind, generated: usize) -> Self {
        Self::with(kind, generated, demo::Options::default())
    }

    pub fn with(kind: ViewKind, generated: usize, options: demo::Options) -> Self {
        let clock = demo::Clock::fixed();
        let data = DataSet::with_generated(&clock, generated);
        Self::on(kind, DemoBackend::with(data, clock, options))
    }

    /// Another start of the application with what is stored now, after its window was closed.
    pub fn again(&self, kind: ViewKind) -> Self {
        self.window.close();
        let saved = Rc::new(Cell::new(false));
        glib::spawn_future_local({
            let saved = saved.clone();
            async move { saved.set(ui_kit::all_saved().await.is_ok()) }
        });
        wait_until("everything is saved", || saved.get());
        Self::on(kind, self.backend.clone())
    }

    fn on(kind: ViewKind, backend: DemoBackend) -> Self {
        let shared: Arc<dyn Backend> = Arc::new(backend.clone());
        let overlay = adw::ToastOverlay::new();
        let data = LiveData::new(shared.clone(), Clock::fixed(backend.clock().now()));
        let cx = ViewContext {
            data,
            selection: Selection::new(),
            edits: Edits::new(shared, Toasts::new(&overlay)),
            options: ViewOptions::new(ViewSettings::default()),
            prefs: Prefs::default(),
            navigate: Rc::new(NoNavigation),
        };
        let view = ui_table::new(kind, cx.clone());
        overlay.set_child(Some(&view.widget()));
        let window = gtk::Window::builder()
            .child(&overlay)
            .default_width(1200)
            .default_height(800)
            .css_classes(["main"])
            .build();
        window.present();
        Self { backend, cx, view, window }
    }

    /// Opens a scope the way the application does, and waits for its tasks.
    pub fn open(&self, scope: Scope) {
        self.cx.data.set_scope(scope);
        self.view.set_scope(scope);
        self.view.set_visible(true);
        wait_until("the tasks are there", || self.cx.data.load() == ui_kit::Load::Ready);
        settle();
        self.view.focus();
        settle();
    }

    pub fn folder(kind: ViewKind, folder: FolderId) -> Self {
        let this = Self::new(kind, 0);
        this.open(Scope::Folder(folder));
        this
    }

    pub fn run(&self, command: &str) {
        let commands = self.view.commands();
        let found = commands.iter().find(|known| known.id == command);
        found.unwrap_or_else(|| panic!("no command {command}")).run();
        settle();
    }

    /// What the rows say, from top to bottom.
    pub fn rows(&self) -> Vec<String> {
        let mut rows: Vec<(f32, String)> = Vec::new();
        visit(self.view.widget().upcast_ref(), &mut |widget| {
            if widget.css_name() == "table-row" && widget.is_child_visible() {
                let y = widget.compute_bounds(&self.window).map_or(0.0, |bounds| bounds.y());
                rows.push((y, describe::label(widget).unwrap_or_default()));
            }
        });
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, label)| label).collect()
    }

    /// Everything drawn inside the rows and the header: kind, label, state and left edge.
    pub fn parts(&self) -> Vec<(&'static str, String, String, i32)> {
        let mut parts = Vec::new();
        visit(self.view.widget().upcast_ref(), &mut |widget| {
            parts.extend(
                describe::parts(widget)
                    .into_iter()
                    .map(|part| (part.kind, part.label, part.state, part.bounds.x() as i32)),
            );
        });
        parts
    }

    pub fn state(&self, kind: &str, label: &str) -> Option<String> {
        let parts = self.parts();
        parts.into_iter().find(|part| part.0 == kind && part.1 == label).map(|part| part.2)
    }

    pub fn named(&self, name: &str) -> Option<gtk::Widget> {
        let mut found = None;
        visit(self.window.upcast_ref(), &mut |widget| {
            if widget.widget_name() == name || describe::label(widget).as_deref() == Some(name) {
                found.get_or_insert_with(|| widget.clone());
            }
        });
        found
    }

    pub fn scroller(&self) -> gtk::Adjustment {
        let mut found = None;
        visit(self.view.widget().upcast_ref(), &mut |widget| {
            if let Some(scroller) = widget.downcast_ref::<gtk::ScrolledWindow>() {
                found.get_or_insert_with(|| scroller.vadjustment());
            }
        });
        found.expect("something scrolls")
    }

    pub fn is_enabled(&self, command: &str) -> bool {
        let commands = self.view.commands();
        let found = commands.iter().find(|known| known.id == command);
        found.unwrap_or_else(|| panic!("no command {command}")).is_enabled()
    }

    /// Chooses an entry of the picker that is open, and returns the picker.
    pub fn choose(&self, at: u32) -> gtk::Popover {
        let mut list = None;
        visit(self.window.upcast_ref(), &mut |widget| {
            if widget.is_mapped()
                && let Some(found) = widget.downcast_ref::<gtk::ListView>()
            {
                list = Some(found.clone());
            }
        });
        let list = list.expect("a picker");
        list.emit_by_name::<()>("activate", &[&at]);
        settle();
        list.ancestor(gtk::Popover::static_type()).and_downcast().expect("around the list")
    }

    pub fn task(&self, title: &str) -> TaskId {
        let set = self.cx.data.tasks();
        let found = set.tasks.iter().find(|task| task.title == title);
        found.unwrap_or_else(|| panic!("no task {title}")).id
    }
}

pub fn visit(widget: &gtk::Widget, f: &mut impl FnMut(&gtk::Widget)) {
    f(widget);
    let mut child = widget.first_child();
    while let Some(widget) = child {
        visit(&widget, f);
        child = widget.next_sibling();
    }
}

/// Lets GTK work until nothing is left to do, and at least two frames are drawn.
pub fn settle() {
    let end = Instant::now() + Duration::from_millis(60);
    wait_until("time passes", || Instant::now() > end);
    // A busy machine needs longer. What waits for its turn can ask for another frame.
    wait_until_idle();
    let clocks: Vec<_> = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| Some((window.frame_clock()?, window)))
        .map(|(clock, window)| (clock.frame_counter() + 2, clock, window))
        .collect();
    wait_until("two frames are drawn", || {
        clocks.iter().all(|(wanted, clock, window)| {
            window.queue_draw();
            !window.is_mapped() || clock.frame_counter() >= *wanted
        })
    });
    wait_until_idle();
}

fn wait_until_idle() {
    let is_idle = Rc::new(Cell::new(false));
    glib::idle_add_local_full(glib::Priority::LOW, {
        let is_idle = is_idle.clone();
        move || {
            is_idle.set(true);
            glib::ControlFlow::Break
        }
    });
    wait_until("nothing is left to do", || is_idle.get());
}

pub fn wait_until(what: &str, done: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let limit = Instant::now() + Duration::from_secs(10);
    // Wakes the loop while nothing happens.
    let tick = glib::timeout_add_local(Duration::from_millis(5), || glib::ControlFlow::Continue);
    while !done() {
        assert!(Instant::now() < limit, "waited too long until {what}");
        context.iteration(true);
    }
    tick.remove();
}
