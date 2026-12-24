//! Runs a test with the main window: starts the test program again inside a headless compositor.

#[expect(dead_code, reason = "the screenshot tool also needs the pointer")]
#[path = "../../examples/shot/input.rs"]
mod input;

#[path = "../../examples/shot/agent.rs"]
pub mod agent;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use demo::DemoBackend;
use gtk::graphene::Rect;
use gtk::{gio, glib};
use model::{FolderId, Scope};
use ui_kit::{Clock, Preferences, Style, ViewKind, describe};

pub use input::{Input, LEFT};

pub type Failure = Box<dyn std::error::Error>;

/// Tells the process that it runs inside the compositor, and where its files are.
const INSIDE: &str = "SHRIKE_WINDOW_TEST";
const PASSED: &str = "passed in the window";

/// What the desktop looks like before the window opens.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub size: (i32, i32),
    pub style: Style,
    pub high_contrast: bool,
    /// The name of GNOME's accent color.
    pub accent: &'static str,
    /// The system's setting for larger text, 1.0 for none.
    pub text_scale: f64,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            size: (1280, 800),
            style: Style::Light,
            high_contrast: false,
            accent: "blue",
            text_scale: 1.0,
        }
    }
}

/// Runs `act` once for each look, every time in a new process and compositor. `name` is the full
/// name of the test that calls this. The runs share the folder [`Desktop::files`].
pub fn play(
    name: &str,
    looks: &[Look],
    act: impl AsyncFn(usize, Desktop) -> Result<(), Failure> + 'static,
) {
    if let Some(files) = std::env::var_os(INSIDE) {
        let files = PathBuf::from(files);
        let run = std::env::var("RUN").ok().and_then(|run| run.parse().ok()).expect("a number");
        inside(run, looks[run], files, act).expect("no failure in the window");
        println!("{PASSED}");
        return;
    }
    // Short on purpose: the paths of sockets are limited to about a hundred characters.
    let home = std::env::temp_dir().join(format!("window-{}", std::process::id()));
    for (run, look) in looks.iter().enumerate() {
        let place = home.join(run.to_string());
        std::fs::create_dir_all(&place).expect("a folder for the compositor");
        let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&place, private).expect("permissions of an own folder");
        let mut command = Command::new("timeout");
        command
            .args(["--kill-after=5", "100", "cage", "--"])
            .arg(std::env::current_exe().expect("the path of this program"))
            .args(["--exact", name, "--nocapture", "--include-ignored", "--test-threads=1"])
            .env(INSIDE, &home)
            .env("RUN", run.to_string())
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("XDG_RUNTIME_DIR", &place)
            .env("XDG_CONFIG_HOME", place.join("config"))
            .env("XDG_CACHE_HOME", place.join("cache"))
            .env("XDG_DATA_HOME", place.join("data"))
            .env("HOME", &place)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("GDK_DEBUG", "no-portals,default-settings")
            .env("GTK_A11Y", "none")
            .env("GIO_USE_VFS", "local")
            .env("GSETTINGS_BACKEND", "memory")
            .env("ADW_DEBUG_ACCENT_COLOR", look.accent)
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .stdin(Stdio::null());
        if look.high_contrast {
            command.env("ADW_DEBUG_HIGH_CONTRAST", "1");
        }
        let output = command.output().expect("run this with ./dev/run, which has the compositor");
        let said = String::from_utf8_lossy(&output.stdout);
        let log = String::from_utf8_lossy(&output.stderr);
        if !said.contains(PASSED) {
            let _removed = std::fs::remove_dir_all(&home);
            panic!("{look:?}:\n{said}\n{log}");
        }
        let complaints: Vec<_> = log
            .lines()
            .filter(|line| line.contains("-CRITICAL **") || line.contains("-WARNING **"))
            .collect();
        assert!(complaints.is_empty(), "GTK complained:\n{}", complaints.join("\n"));
    }
    std::fs::remove_dir_all(&home).expect("the folder from above");
}

fn inside(
    run: usize,
    look: Look,
    files: PathBuf,
    act: impl AsyncFn(usize, Desktop) -> Result<(), Failure> + 'static,
) -> Result<(), Failure> {
    let _watch = file_watch()?;
    let (width, height) = look.size;
    set_size(look.size)?;
    let mut input = Input::connect(look.size)?;
    // Out of the way, so that nothing is hovered.
    input.move_to((f64::from(width), f64::from(height)))?;
    let application = adw::Application::builder()
        .application_id(app::APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.connect_startup(|_| app::init());
    let result = Rc::new(RefCell::new(None));
    let start = RefCell::new(Some((act, input)));
    application.connect_activate({
        let result = result.clone();
        move |application| {
            let Some((act, input)) = start.take() else { return };
            let (application, result, files) = (application.clone(), result.clone(), files.clone());
            let hold = application.hold();
            glib::spawn_future_local(async move {
                let input = Rc::new(RefCell::new(input));
                let desktop = Desktop { application: application.clone(), input, look, files };
                result.replace(Some(act(run, desktop).await));
                drop(hold);
                application.quit();
            });
        }
    });
    application.run_with_args::<&str>(&[]);
    result.take().unwrap_or_else(|| Err("the application ended too early".into()))
}

/// Changes the size of the display, which the window always fills.
fn set_size((width, height): (i32, i32)) -> Result<(), Failure> {
    let mode = format!("{width}x{height}");
    let arguments = ["--output", "HEADLESS-1", "--custom-mode", &mode];
    if !Command::new("wlr-randr").args(arguments).status()?.success() {
        return Err(format!("the compositor refused the size {mode}").into());
    }
    Ok(())
}

/// Makes sure that this process hears of changed files at once. The kernel gives each user a limited
/// number of watches, and a desktop and many tests at the same time can have all of them. GIO then
/// looks every five seconds, for as long as the process runs, so this waits before GIO decides.
#[expect(clippy::disallowed_methods, reason = "there is no event loop yet, and nothing else to do")]
fn file_watch() -> Result<gio::FileMonitor, Failure> {
    for _ in 0..300 {
        if rustix::fs::inotify::init(rustix::fs::inotify::CreateFlags::CLOEXEC).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let file = gio::File::for_path(std::env::temp_dir().join("window-watch"));
    let watch = file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)?;
    match watch.type_().name() {
        "GInotifyFileMonitor" => Ok(watch),
        other => {
            Err(format!("no file watch is free (fs.inotify.max_user_instances): {other}").into())
        }
    }
}

/// Where windows can be opened.
#[derive(Clone)]
pub struct Desktop {
    application: adw::Application,
    input: Rc<RefCell<Input>>,
    look: Look,
    /// Kept until the last run of the test has ended.
    pub files: PathBuf,
}

impl Desktop {
    /// Opens the main window with the invented data, and waits until all of it is drawn.
    pub async fn open(&self, theme: Option<&Path>) -> Result<Stage, Failure> {
        self.open_with(theme, DemoBackend::new()).await
    }

    /// The same with a backend of the test, for example one whose answers take a while.
    pub async fn open_with(
        &self,
        theme: Option<&Path>,
        demo: DemoBackend,
    ) -> Result<Stage, Failure> {
        let settings = gtk::Settings::default().ok_or("no display")?;
        settings.set_gtk_enable_animations(false);
        settings.set_gtk_cursor_blink(false);
        settings.set_gtk_decoration_layout(Some("appmenu:close"));
        settings.set_gtk_font_name(Some("Adwaita Sans 11"));
        settings.set_gtk_xft_dpi((96.0 * 1024.0 * self.look.text_scale).round() as i32);
        let (backend, clock) = (Arc::new(demo.clone()), Clock::fixed(demo.clock().now()));
        let agents = agent::agents(backend.clone(), clock.clone());
        agents.start();
        let options = app::Options {
            backend,
            clock,
            theme: theme.map(Path::to_owned),
            preferences: Some(Preferences { style: self.look.style, ..Preferences::default() }),
            account: None,
            agents: agents.clone(),
        };
        let window = app::open(&self.application, options).await;
        let frames = Rc::new(Cell::new(0));
        window.window().connect_realize({
            let frames = frames.clone();
            move |window| {
                if let Some(clock) = window.frame_clock() {
                    let frames = frames.clone();
                    clock.connect_after_paint(move |_| frames.set(frames.get() + 1));
                }
            }
        });
        window.window().present();
        let stage =
            Stage { demo, agents, window, input: self.input.clone(), frames, size: self.look.size };
        let active = || stage.window.window().is_active();
        stage.until("the window is active", active).await?;
        stage.settle().await;
        Ok(stage)
    }
}

/// The main window.
pub struct Stage {
    pub demo: DemoBackend,
    pub agents: app::Agents,
    pub window: app::Window,
    input: Rc<RefCell<Input>>,
    frames: Rc<Cell<u64>>,
    pub size: (i32, i32),
}

pub async fn pause(milliseconds: u64) {
    glib::timeout_future(Duration::from_millis(milliseconds)).await;
}

impl Stage {
    pub fn root(&self) -> gtk::Widget {
        self.window.window().clone().upcast()
    }

    /// Waits until nothing has been drawn for a while.
    pub async fn settle(&self) {
        let display = WidgetExt::display(self.window.window());
        let mut quiet = 0;
        for _ in 0..250 {
            let before = self.frames.get();
            display.sync();
            pause(20).await;
            quiet = if self.frames.get() == before { quiet + 1 } else { 0 };
            if quiet == 3 {
                break;
            }
        }
    }

    pub async fn until(&self, what: &str, done: impl Fn() -> bool) -> Result<(), Failure> {
        for _ in 0..1000 {
            if done() {
                return Ok(());
            }
            pause(10).await;
        }
        let focus = self.focus().map(|focus| name_of(&focus));
        Err(format!("waited too long until {what}; the focus is in {focus:?}").into())
    }

    /// Presses a key as a keyboard would, such as `ctrl+2`.
    pub async fn key(&self, key: &str) -> Result<(), Failure> {
        self.input.borrow_mut().key(key)?;
        self.settle().await;
        Ok(())
    }

    /// Types on the keyboard. Only what a keyboard has on its keys can be typed.
    pub async fn type_text(&self, text: &str) -> Result<(), Failure> {
        for c in text.chars() {
            self.input.borrow_mut().type_char(c)?;
        }
        self.settle().await;
        Ok(())
    }

    /// Uses the pointer, or keys that stay down meanwhile.
    pub async fn point(
        &self,
        act: impl FnOnce(&mut Input) -> anyhow::Result<()>,
    ) -> Result<(), Failure> {
        act(&mut self.input.borrow_mut())?;
        self.settle().await;
        Ok(())
    }

    /// Another size of the window. The pointer still counts in the first one.
    pub async fn resize(&mut self, size: (i32, i32)) -> Result<(), Failure> {
        set_size(size)?;
        self.size = size;
        let root = self.root();
        let is_done = || (root.width(), root.height()) == size;
        self.until(&format!("the window has {size:?}"), is_done).await?;
        self.settle().await;
        Ok(())
    }

    /// Opens a folder in a view, or My Work, and waits for its tasks.
    pub async fn go(&self, kind: ViewKind, folder: FolderId) -> Result<(), Failure> {
        let (page, scope) = match kind {
            ViewKind::MyWork => (app::Page::MyWork, Scope::MyWork),
            _ => (app::Page::Folder(folder, kind), Scope::Folder(folder)),
        };
        self.window.go(page);
        self.has_tasks(kind, scope).await
    }

    /// Waits until this view shows the tasks of the scope.
    pub async fn has_tasks(&self, kind: ViewKind, scope: Scope) -> Result<(), Failure> {
        let data = &self.window.context().data;
        self.until(&format!("the tasks are in {}", kind.id()), || {
            data.scope() == Some(scope)
                && data.load() == ui_kit::Load::Ready
                && self.named(kind.id()).is_some()
        })
        .await?;
        self.settle().await;
        Ok(())
    }

    pub fn focus(&self) -> Option<gtk::Widget> {
        gtk::prelude::RootExt::focus(self.window.window())
    }

    /// A widget on screen, by its name.
    pub fn named(&self, name: &str) -> Option<gtk::Widget> {
        let mut found = None;
        visit(&self.root(), &mut |widget| {
            if widget.widget_name() == name {
                found.get_or_insert_with(|| widget.clone());
            }
        });
        found
    }

    /// A button on screen, by what it says.
    pub fn button(&self, text: &str) -> Option<gtk::Button> {
        let mut found = None;
        visit(&self.root(), &mut |widget| {
            let button = widget.downcast_ref::<gtk::Button>();
            if let Some(button) = button.filter(|b| b.label().as_deref() == Some(text)) {
                found.get_or_insert_with(|| button.clone());
            }
        });
        found
    }

    /// Whether the focus is in this widget or on it.
    pub fn has_focus_in(&self, name: &str) -> bool {
        let (Some(focus), Some(widget)) = (self.focus(), self.named(name)) else { return false };
        focus == widget || focus.is_ancestor(&widget)
    }
}

/// Every widget on screen, from the outside to the inside.
pub fn visit(widget: &gtk::Widget, f: &mut impl FnMut(&gtk::Widget)) {
    if !widget.is_mapped() || widget.width() == 0 || widget.height() == 0 {
        return;
    }
    f(widget);
    for child in children(widget) {
        visit(&child, f);
    }
}

pub fn children(widget: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> + use<> {
    std::iter::successors(widget.first_child(), WidgetExt::next_sibling)
}

/// How a person would find the widget: what it is, its name and its text.
pub fn name_of(widget: &gtk::Widget) -> String {
    let text = describe::label(widget)
        .or_else(|| Some(widget.downcast_ref::<gtk::Label>()?.text().into()))
        .unwrap_or_default();
    let above = widget.ancestor(gtk::Button::static_type()).filter(|_| text.is_empty());
    let above = above.and_then(|above| describe::label(&above)).unwrap_or_default();
    format!("{} #{} \"{text}{above}\"", widget.type_().name(), widget.widget_name())
}

/// Where a widget is in its window.
pub fn bounds(widget: &gtk::Widget) -> Option<Rect> {
    let native = widget.native()?;
    widget.compute_bounds(&native)
}

/// What is drawn now, as rows of pixels.
pub fn picture(widget: &gtk::Widget) -> Option<Picture> {
    let node = drawn(widget)?;
    let (width, height) = (widget.width(), widget.height());
    let area = Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture = widget.native()?.renderer()?.render_texture(node, Some(&area));
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    texture.download(&mut pixels, stride);
    Some(Picture { width: width as usize, pixels })
}

/// The description of what a widget has drawn, which GTK keeps until the widget draws again.
pub fn drawn(widget: &gtk::Widget) -> Option<gtk::gsk::RenderNode> {
    let image = gtk::WidgetPaintable::new(Some(widget)).current_image();
    let snapshot = gtk::Snapshot::new();
    image.snapshot(&snapshot, f64::from(widget.width()), f64::from(widget.height()));
    snapshot.to_node()
}

#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    /// Blue, green, red and opacity of each.
    pub pixels: Vec<u8>,
}
