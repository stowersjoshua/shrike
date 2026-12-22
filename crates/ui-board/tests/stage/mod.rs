//! Runs a test with a real window: starts the test program again inside a headless compositor.

mod meter;

use std::future::Future;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use demo::DemoBackend;
use gtk::glib;
use gtk::prelude::*;
use model::{Backend, Scope, TaskId};
use ui_kit::describe::{self, Part};
use ui_kit::{
    Clock, Edits, LiveData, NoNavigation, Prefs, Selection, Toasts, View, ViewContext, ViewOptions,
};

use meter::Meter;

const INSIDE: &str = "WRIKE_CLIENT_TEST_INSIDE";

/// A window that shows the board of one folder.
pub struct Stage {
    pub demo: DemoBackend,
    pub context: ViewContext,
    pub view: Rc<dyn View>,
    pub window: gtk::Window,
    pub meter: Meter,
}

/// `name` is the full name of the test that calls this.
#[expect(
    clippy::disallowed_methods,
    reason = "blocking here runs the main loop, so the window goes on"
)]
pub fn play<F: Future<Output = ()>>(name: &str, act: impl FnOnce() -> F) {
    if std::env::var_os(INSIDE).is_some() {
        glib::MainContext::default().block_on(act());
        return;
    }
    let home = std::env::temp_dir().join(format!("wrike-client-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a directory for the compositor");
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&home, private).expect("permissions of an own directory");
    let program = std::env::current_exe().expect("the path of this program");
    let output = Command::new("timeout")
        .args(["60", "cage", "--"])
        .arg(program)
        .args(["--exact", name, "--nocapture", "--include-ignored", "--test-threads=1"])
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env(INSIDE, "1")
        .env("XDG_RUNTIME_DIR", &home)
        .env("HOME", &home)
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GSK_RENDERER", "cairo")
        .stdin(Stdio::null())
        .output()
        .expect("run this with ./dev/run, which has the compositor");
    std::fs::remove_dir_all(&home).expect("the directory from above");
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    for (_, measured) in text.lines().filter_map(|line| line.split_once("measured: ")) {
        println!("{measured}");
    }
    assert!(text.contains("1 passed"), "{text}\n{errors}");
}

pub async fn wait(milliseconds: u64) {
    glib::timeout_future(Duration::from_millis(milliseconds)).await;
}

impl Stage {
    pub async fn open(demo: DemoBackend, scope: Scope, size: (i32, i32)) -> Self {
        let stage = Self::prepare(demo, size);
        stage.show(scope);
        wait(300).await;
        stage
    }

    /// The board without any tasks yet.
    pub fn prepare(demo: DemoBackend, size: (i32, i32)) -> Self {
        adw::init().expect("a display");
        ui_kit::init();
        let backend: Arc<dyn Backend> = Arc::new(demo.clone());
        let toasts = Toasts::new(&adw::ToastOverlay::new());
        let context = ViewContext {
            data: LiveData::new(backend.clone(), Clock::fixed(demo.clock().now())),
            selection: Selection::new(),
            edits: Edits::new(backend, toasts),
            options: ViewOptions::default(),
            prefs: Prefs::default(),
            navigate: Rc::new(NoNavigation),
        };
        let view = ui_board::new(context.clone());
        let meter = Meter::new(&view.widget());
        let window = gtk::Window::builder()
            .default_width(size.0)
            .default_height(size.1)
            .child(&meter)
            .css_classes(["main"])
            .build();
        window.present();
        Self { demo, context, view, window, meter }
    }

    pub fn show(&self, scope: Scope) {
        self.context.data.set_scope(scope);
        self.view.set_scope(scope);
        self.view.set_visible(true);
    }

    /// Runs a command as its key would.
    pub async fn run(&self, id: &str) {
        let commands = self.view.commands();
        commands.iter().find(|command| command.id == id).expect("a command of the board").run();
        wait(100).await;
    }

    pub fn task(&self, id: TaskId) -> model::Task {
        self.context.data.task(id).expect("a task of the folder")
    }

    /// Everything on screen that has a name: the column headings, and the cards in them.
    pub fn columns(&self) -> Vec<(String, Vec<Part>)> {
        let mut found = Vec::new();
        walk(&self.window.clone().upcast(), &mut |widget| {
            if widget.has_css_class("board-column")
                && let Some(label) = describe::label(widget)
            {
                let mut cards = Vec::new();
                walk(widget, &mut |inner| {
                    if inner.is_child_visible() {
                        let parts = describe::parts(inner).into_iter();
                        cards.extend(parts.filter(|part| part.kind == "card"));
                    }
                });
                found.push((label, cards));
            }
        });
        found
    }

    /// The column that shows the card.
    pub fn column_of(&self, title: &str) -> Option<String> {
        let columns = self.columns().into_iter();
        columns
            .filter(|(_, cards)| cards.iter().any(|card| card.label == title))
            .map(|(label, _)| label)
            .next()
    }

    /// Why something cannot be done, as shown in a column.
    pub fn refusal(&self) -> Option<String> {
        let mut text = None;
        walk(&self.window.clone().upcast(), &mut |widget| {
            let parts = describe::parts(widget).into_iter();
            text = parts.filter(|p| p.kind == "refusal").map(|p| p.label).next().or(text.take());
        });
        text
    }

    /// The text of the bar above the board, if it is shown.
    pub fn notice(&self) -> Option<String> {
        let mut text = None;
        walk(&self.window.clone().upcast(), &mut |widget| {
            if let Some(banner) = widget.downcast_ref::<adw::Banner>()
                && banner.is_revealed()
            {
                text = Some(banner.title().to_string());
            }
        });
        text
    }

    /// What scrolls the cards of the first column.
    pub fn first_column_scroll(&self) -> gtk::Adjustment {
        let mut found = None;
        walk(&self.window.clone().upcast(), &mut |widget| {
            if found.is_none()
                && let Some(scroller) = widget.downcast_ref::<gtk::ScrolledWindow>()
                && scroller.parent().is_some_and(|parent| parent.has_css_class("board-column"))
            {
                found = Some(scroller.vadjustment());
            }
        });
        found.expect("a column")
    }

    /// Titles of the cards of a column that are inside its visible part, with their height there.
    pub fn in_view(&self, column: usize) -> Vec<(String, i32)> {
        let mut columns = Vec::new();
        walk(&self.window.clone().upcast(), &mut |widget| {
            if widget.has_css_class("board-column") {
                let mut cards = Vec::new();
                walk(widget, &mut |inner| {
                    let bounds = inner.compute_bounds(widget);
                    if let (true, Some(bounds)) = (inner.is_child_visible(), bounds) {
                        let parts = describe::parts(inner).into_iter();
                        let inside = bounds.y() > 40.0 && bounds.y() < widget.height() as f32;
                        cards.extend(
                            parts
                                .filter(|part| part.kind == "card" && inside)
                                .map(|part| (part.label, bounds.y() as i32)),
                        );
                    }
                });
                cards.sort_by_key(|(_, y)| *y);
                columns.push(cards);
            }
        });
        columns.swap_remove(column)
    }
}

fn walk(widget: &gtk::Widget, visit: &mut impl FnMut(&gtk::Widget)) {
    visit(widget);
    let mut child = widget.first_child();
    while let Some(widget) = child {
        walk(&widget, visit);
        child = widget.next_sibling();
    }
}
