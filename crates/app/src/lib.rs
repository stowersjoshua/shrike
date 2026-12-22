//! The application: window, navigation, actions and preferences.
//!
//! `main.rs` starts it for people; `examples/shot` drives the same code for screenshots.

mod commands;
mod header;
mod history;
mod local;
mod pages;
mod palette;
mod preferences;
mod saved_views;
mod sidebar;
mod sync_button;
mod task_edits;
mod views;
mod window;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::glib;
use model::Backend;
use ui_kit::{Clock, LiveData, Load, Preferences, Prefs, Style, ThemeFile};

pub use history::Page;
pub use palette::Mode;
pub use window::Window;

/// Application id, also the name of the icon and the desktop file.
pub const APP_ID: &str = "io.github.stowersjoshua.WrikeClient";

/// Longer than local data needs. After this the window appears without it.
const FIRST_DATA: Duration = Duration::from_millis(120);

/// How to start.
#[derive(Clone)]
pub struct Options {
    pub backend: Arc<dyn Backend>,
    pub clock: Clock,
    /// The user's theme file, if one should be used.
    pub theme: Option<PathBuf>,
    /// Used instead of the saved ones.
    pub preferences: Option<Preferences>,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Options").field("clock", &self.clock).finish_non_exhaustive()
    }
}

/// Builds the main window and waits for its first data, so that the first frame shows content.
/// The caller presents it. Call [`init`] once before.
pub async fn open(app: &adw::Application, options: Options) -> Window {
    let started = std::time::Instant::now();
    let theme = options.theme.as_deref().and_then(|path| {
        let display = gtk::gdk::Display::default()?;
        Some(ThemeFile::watch(&display, path))
    });
    let data = LiveData::new(options.backend.clone(), options.clock);
    let local = local::Local::new(options.backend);
    let saved = local.load().await;
    let prefs = Prefs::new(options.preferences.unwrap_or(saved));
    // Before any widget exists, or all of them are styled twice.
    apply_style(prefs.get().style);
    tracing::debug!(ms = ms(started), "startup: local state read");
    let window = Window::new(app, data.clone(), local, prefs, theme);
    window.restore();
    tracing::debug!(ms = ms(started), "startup: window built");
    if data.load() == Load::Loading {
        wait_for_data(&data).await;
    }
    window.focus_view();
    tracing::debug!(ms = ms(started), load = ?data.load(), "startup: first data");
    window
}

pub(crate) fn apply_style(style: Style) {
    adw::StyleManager::default().set_color_scheme(match style {
        Style::System => adw::ColorScheme::Default,
        Style::Light => adw::ColorScheme::ForceLight,
        Style::Dark => adw::ColorScheme::ForceDark,
    });
}

/// Loads styles and icons. Call it after `adw::init`, which an `adw::Application` does itself.
pub fn init() {
    if let Err(error) = gtk::gio::resources_register_include!("app.gresource") {
        tracing::error!(%error, "the application icon is missing");
    }
    ui_kit::init();
    ui_kit::add_style(include_str!("style.css"));
}

async fn wait_for_data(data: &LiveData) {
    let (sender, receiver) = async_channel::bounded::<()>(1);
    let done = Rc::new(Cell::new(false));
    let _subscription = data.on_tasks({
        let sender = sender.clone();
        move |_| {
            // Full means that it was already reported.
            let _sent = sender.try_send(());
        }
    });
    let timeout = done.clone();
    glib::timeout_add_local_once(FIRST_DATA, move || {
        if !timeout.get() {
            let _sent = sender.try_send(());
        }
    });
    let _received = receiver.recv().await;
    done.set(true);
}

fn ms(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}
