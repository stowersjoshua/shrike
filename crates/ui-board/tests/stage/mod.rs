//! Runs a test with a real window: starts the test program again inside a headless compositor.

mod meter;

use std::cell::Cell;
use std::future::Future;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use demo::DemoBackend;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib, graphene};
use model::{Backend, Scope, TaskId};
use ui_kit::describe::{self, Part};
use ui_kit::{
    Clock, Edits, LiveData, NoNavigation, Prefs, Selection, Toasts, View, ViewContext, ViewOptions,
};

use meter::Meter;

const INSIDE: &str = "SHRIKE_TEST_INSIDE";

/// GDK says this about its own bookkeeping if the compositor gets no time to answer a frame. It is
/// about the machine, not about what the board does.
const LATE_FRAME: &str = "gdk_frame_timings_throttling_hint: runtime check failed";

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
    // Short, because the path of a socket may not have more than 108 bytes, and names of tests are long.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let home = std::env::temp_dir().join(format!("board-{}-{number}", std::process::id()));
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
        .env("GTK_A11Y", "none")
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
    let warnings: Vec<_> = errors
        .lines()
        .filter(|line| line.contains("-CRITICAL **") || line.contains("-WARNING **"))
        .filter(|line| !line.contains(LATE_FRAME))
        .collect();
    assert!(warnings.is_empty(), "GTK complained:\n{}", warnings.join("\n"));
}

/// For measurements only. A test waits for what it needs, because a busy machine needs longer.
pub async fn wait(milliseconds: u64) {
    glib::timeout_future(Duration::from_millis(milliseconds)).await;
}

/// Waits until it is so, however long that takes on this machine.
pub async fn until(what: &str, done: impl Fn() -> bool) {
    let limit = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < limit, "waited too long until {what}");
        wait(5).await;
    }
}

/// Waits until the main loop has nothing left to do.
async fn idle() {
    glib::timeout_future_with_priority(glib::Priority::LOW, Duration::ZERO).await;
}

impl Stage {
    pub async fn open(demo: DemoBackend, scope: Scope, size: (i32, i32)) -> Self {
        let stage = Self::prepare(demo, size);
        stage.show(scope);
        until("the window is there", || stage.window.is_mapped()).await;
        until("the cards are there", || stage.columns().iter().any(|(_, cards)| !cards.is_empty()))
            .await;
        stage.settle().await;
        stage
    }

    /// Waits until everything asked for so far is done and on screen. An edit is answered, then
    /// the changed tasks are read, then they are arranged: three rounds are enough for that.
    pub async fn settle(&self) {
        for _ in 0..3 {
            // The answers come in the order of the questions, so this is the last of them.
            let _nothing = self.demo.load_local("nothing".to_owned()).await;
            idle().await;
            self.frames(2).await;
        }
        idle().await;
    }

    /// Waits until this many frames are drawn. A window that is closed draws none.
    async fn frames(&self, count: u32) {
        let left = Rc::new(Cell::new(count));
        self.window.add_tick_callback({
            let left = left.clone();
            move |window, _| {
                window.queue_draw();
                left.set(left.get().saturating_sub(1));
                if left.get() > 0 { glib::ControlFlow::Continue } else { glib::ControlFlow::Break }
            }
        });
        until("frames are drawn", || left.get() == 0 || !self.window.is_mapped()).await;
        // The callback runs before its frame is drawn.
        idle().await;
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
        self.settle().await;
    }

    /// Where a card is, by the name of its column as [`Stage::columns`] has it.
    pub fn card(&self, column: &str, title: &str) -> (f64, f64) {
        let board = self.view.widget();
        let mut found = None;
        walk(&board, &mut |widget| {
            if widget.has_css_class("board-column")
                && describe::label(widget).is_some_and(|label| label.starts_with(column))
            {
                walk(widget, &mut |inner| {
                    let named = describe::parts(inner).iter().any(|p| p.label == title);
                    if named && inner.is_child_visible() {
                        found = inner.compute_bounds(&board).map(|bounds| bounds.center());
                    }
                });
            }
        });
        let found: graphene::Point = found.expect("a card in view");
        (f64::from(found.x()), f64::from(found.y()))
    }

    /// The left edge of a column or its heading.
    pub fn left_edge(&self, name: &str) -> f64 {
        let board = self.view.widget();
        let mut found = None;
        walk(&board, &mut |widget| {
            if found.is_none() && describe::label(widget).is_some_and(|l| l.starts_with(name)) {
                found = widget.compute_bounds(&board).map(|bounds| f64::from(bounds.x()));
            }
        });
        found.expect("a column")
    }

    fn controllers<T: IsA<gtk::EventController> + IsA<glib::Object>>(&self) -> Vec<T> {
        let all = self.view.widget().observe_controllers();
        (0..all.n_items()).filter_map(|at| all.item(at).and_downcast()).collect()
    }

    /// Pressing, moving and letting go as the pointer would. Scenes do it with a real one, but
    /// there nobody else can change something in the middle.
    pub fn press(&self, (x, y): (f64, f64)) {
        self.press_with(gdk::BUTTON_PRIMARY, (x, y));
    }

    pub fn press_with(&self, button: u32, (x, y): (f64, f64)) {
        let clicks = self.controllers::<gtk::GestureClick>().into_iter();
        for click in clicks.filter(|click| click.button() == button) {
            click.emit_by_name::<()>("pressed", &[&1_i32, &x, &y]);
        }
    }

    /// From where it was pressed.
    pub fn drag(&self, (x, y): (f64, f64)) {
        for drag in self.controllers::<gtk::GestureDrag>() {
            drag.emit_by_name::<()>("drag-update", &[&x, &y]);
        }
    }

    pub async fn release(&self) {
        self.let_go();
        self.settle().await;
    }

    /// Without waiting for what comes of it.
    pub fn let_go(&self) {
        for drag in self.controllers::<gtk::GestureDrag>() {
            drag.emit_by_name::<()>("drag-end", &[&0.0, &0.0]);
        }
    }

    pub async fn drag_card(&self, from: (f64, f64), to: (f64, f64)) {
        self.press(from);
        self.drag((to.0 - from.0, to.1 - from.1));
        self.release().await;
    }

    pub async fn key(&self, key: gdk::Key) {
        self.key_with(key, gdk::ModifierType::empty()).await;
    }

    pub async fn key_with(&self, key: gdk::Key, state: gdk::ModifierType) {
        let _handled = self.controllers::<gtk::EventControllerKey>().iter().any(|keys| {
            keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0_u32, &state])
        });
        self.settle().await;
    }

    /// Titles of the cards under the pointer, or the card with the keyboard.
    pub fn parts(&self, kind: &str, state: &str) -> Vec<String> {
        let mut found = Vec::new();
        walk(&self.view.widget(), &mut |widget| {
            if widget.is_child_visible() {
                let parts = describe::parts(widget).into_iter();
                let parts = parts.filter(|p| p.kind == kind && p.state.contains(state));
                found.extend(parts.map(|part| part.label));
            }
        });
        found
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

    /// The column with a frame, which says that the keyboard is there but on no card.
    pub fn column_with_focus(&self) -> Option<String> {
        let mut found = None;
        walk(&self.window.clone().upcast(), &mut |widget| {
            if widget.has_css_class("board-column") && widget.has_css_class("cursor") {
                found = describe::label(widget);
            }
        });
        found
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

    /// Scrolls the first column and waits until that is on screen.
    pub async fn scroll(&self, to: f64) {
        self.first_column_scroll().set_value(to);
        self.settle().await;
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
