//! Runs a test with a real window: starts the test program again inside a headless compositor.

use std::future::Future;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use demo::DemoBackend;
use gtk::glib::translate::IntoGlib;
use gtk::prelude::*;
use gtk::{gdk, glib};
use model::{Backend, Scope};
use ui_kit::describe::{self, Part};
use ui_kit::{
    Clock, Edits, LiveData, NoNavigation, Prefs, Selection, Toasts, View, ViewContext, ViewOptions,
};

const INSIDE: &str = "WRIKE_CLIENT_TEST_INSIDE";

/// A window that shows the calendar of one folder.
pub struct Stage {
    pub demo: DemoBackend,
    pub context: ViewContext,
    pub view: Rc<dyn View>,
    pub window: gtk::Window,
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
    // Short, because the path of a socket may not have more than 108 bytes.
    let home = std::env::temp_dir().join(format!("calendar-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("a directory for the compositor");
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    std::fs::set_permissions(&home, private).expect("permissions of an own directory");
    let program = std::env::current_exe().expect("the path of this program");
    let output = Command::new("timeout")
        .args(["60", "cage", "--"])
        .arg(program)
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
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
    assert!(text.contains("1 passed"), "{text}\n{errors}");
    let complaint = |line: &&str| line.contains("-CRITICAL **") || line.contains("-WARNING **");
    let warnings: Vec<_> = errors.lines().filter(complaint).collect();
    assert!(warnings.is_empty(), "GTK complained:\n{}", warnings.join("\n"));
}

pub async fn wait(milliseconds: u64) {
    glib::timeout_future(Duration::from_millis(milliseconds)).await;
}

impl Stage {
    pub async fn open(demo: DemoBackend, scope: Scope) -> Self {
        let stage = Self::prepare(demo, scope);
        stage.show().await;
        stage
    }

    /// The calendar as it was just built: it knows its folder and nothing else yet.
    pub fn prepare(demo: DemoBackend, scope: Scope) -> Self {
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
        context.data.set_scope(scope);
        let view = ui_calendar::new(context.clone());
        view.set_scope(scope);
        let window = gtk::Window::builder()
            .default_width(1200)
            .default_height(800)
            .child(&view.widget())
            .build();
        window.present();
        Self { demo, context, view, window }
    }

    pub async fn show(&self) {
        self.view.set_visible(true);
        wait(300).await;
        self.view.focus();
    }

    /// Runs a command as its key would.
    pub async fn run(&self, id: &str) {
        let commands = self.view.commands();
        let command = commands.iter().find(|command| command.id == id).expect("a command");
        assert!(command.is_enabled(), "{id} is not possible");
        command.run();
        wait(100).await;
    }

    pub fn find<W: IsA<gtk::Widget>>(&self, which: impl Fn(&W) -> bool) -> Option<W> {
        let mut open = vec![self.view.widget()];
        while let Some(widget) = open.pop() {
            let found = widget.clone().downcast::<W>().ok().filter(&which);
            if found.is_some() {
                return found;
            }
            let children = widget.observe_children();
            open.extend((0..children.n_items()).filter_map(|at| children.item(at).and_downcast()));
        }
        None
    }

    pub fn grid(&self) -> gtk::Widget {
        self.find(|widget: &gtk::Widget| widget.widget_name() == "calendar-grid").expect("a grid")
    }

    pub fn list(&self) -> gtk::ListView {
        self.find(|_| true).expect("the list beside the grid")
    }

    /// The menu that is open.
    pub fn menu(&self) -> Option<gtk::PopoverMenu> {
        self.find(|menu: &gtk::PopoverMenu| menu.is_visible())
    }

    /// Something that the grid shows, such as a bar.
    pub fn part(&self, kind: &str, label: &str) -> Option<Part> {
        let mut parts = describe::parts(&self.grid()).into_iter();
        parts.find(|part| part.kind == kind && part.label == label)
    }

    pub fn middle(&self, kind: &str, label: &str) -> (f64, f64) {
        let part = self.part(kind, label).unwrap_or_else(|| panic!("no {kind} {label}"));
        (part.bounds.center().x().into(), part.bounds.center().y().into())
    }

    /// Why something was not done, if that is on screen.
    pub fn reason(&self) -> Option<String> {
        describe::parts(&self.grid()).into_iter().find(|p| p.kind == "note").map(|p| p.label)
    }

    pub async fn key(&self, on: &impl IsA<gtk::Widget>, key: gdk::Key, state: gdk::ModifierType) {
        let _handled = controllers::<gtk::EventControllerKey>(on).iter().any(|keys| {
            keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0_u32, &state])
        });
        wait(100).await;
    }

    pub async fn right_click(&self, on: &impl IsA<gtk::Widget>, (x, y): (f64, f64)) {
        let clicks = controllers::<gtk::GestureClick>(on).into_iter();
        for click in clicks.filter(|click| click.button() == gdk::BUTTON_SECONDARY) {
            click.emit_by_name::<()>("pressed", &[&1_i32, &x, &y]);
        }
        wait(100).await;
    }

    /// Twice on one place of the grid. Every gesture gets each press, in the order of GTK.
    pub async fn double_click(&self, (x, y): (f64, f64)) {
        let grid = self.grid();
        for times in [1_i32, 2] {
            for any in controllers::<gtk::EventController>(&grid) {
                if let Some(drag) = any.downcast_ref::<gtk::GestureDrag>() {
                    drag.emit_by_name::<()>("drag-begin", &[&x, &y]);
                } else if let Some(click) = any.downcast_ref::<gtk::GestureClick>()
                    && click.button() != gdk::BUTTON_SECONDARY
                {
                    click.emit_by_name::<()>("pressed", &[&times, &x, &y]);
                }
            }
            for drag in controllers::<gtk::GestureDrag>(&grid) {
                drag.emit_by_name::<()>("drag-end", &[&0.0, &0.0]);
            }
        }
        wait(100).await;
    }

    /// Presses the button of the pointer on the grid and moves to another place.
    pub async fn hold(&self, from: (f64, f64), to: (f64, f64)) {
        for drag in controllers::<gtk::GestureDrag>(&self.grid()) {
            drag.emit_by_name::<()>("drag-begin", &[&from.0, &from.1]);
            drag.emit_by_name::<()>("drag-update", &[&(to.0 - from.0), &(to.1 - from.1)]);
        }
        wait(50).await;
    }

    pub async fn drop_at(&self, from: (f64, f64), to: (f64, f64)) {
        for drag in controllers::<gtk::GestureDrag>(&self.grid()) {
            drag.emit_by_name::<()>("drag-end", &[&(to.0 - from.0), &(to.1 - from.1)]);
        }
        wait(100).await;
    }
}

fn controllers<T: IsA<gtk::EventController> + IsA<glib::Object>>(
    of: &impl IsA<gtk::Widget>,
) -> Vec<T> {
    let all = of.observe_controllers();
    (0..all.n_items()).filter_map(|at| all.item(at).and_downcast()).collect()
}
