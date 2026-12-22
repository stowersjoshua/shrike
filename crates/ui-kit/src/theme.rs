//! The stylesheet, and the user's theme file on top of it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::palette;

/// Above the application's own style, below what the user forces on every GTK application.
const THEME_PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 50;
/// Editors write in several steps; wait for the last one.
const SETTLE: Duration = Duration::from_millis(40);
/// A palette is a few kilobytes. Anything much larger is not a theme.
const MAX_BYTES: usize = 1024 * 1024;

/// Loads icons and styles. Call once, after GTK is initialized.
pub(crate) fn init(display: &gdk::Display) {
    if let Err(error) = gio::resources_register_include!("ui-kit.gresource") {
        tracing::error!(%error, "icons are missing");
    }
    gtk::IconTheme::for_display(display).add_resource_path("/io/github/stowersjoshua/Shrike/icons");

    add_style(include_str!("style.css"));

    palette::init(display);
    let style = adw::StyleManager::for_display(display);
    style.connect_dark_notify(|_| palette::invalidate());
    style.connect_high_contrast_notify(|_| palette::invalidate());
    style.connect_accent_color_rgba_notify(|_| palette::invalidate());
}

/// Adds rules to the application's style. A view crate calls it once with its own stylesheet.
///
/// Use the variables from `ui-kit/src/style.css` and libadwaita for every color, and prefix class
/// names with the view, such as `.gantt-header`.
pub fn add_style(css: &str) {
    let Some(display) = gdk::Display::default() else { return };
    let provider = gtk::CssProvider::new();
    follow_system(&provider);
    provider.connect_parsing_error(|_, section, error| {
        let line = section.start_location().lines() + 1;
        tracing::error!(line, %error, "mistake in a built-in stylesheet");
    });
    provider.load_from_string(css);
    let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION;
    gtk::style_context_add_provider_for_display(&display, &provider, priority);
}

/// Lets `@media (prefers-color-scheme: dark)` and `prefers-contrast` work in a provider.
fn follow_system(provider: &gtk::CssProvider) {
    fn apply(provider: &gtk::CssProvider, style: &adw::StyleManager) {
        provider.set_prefers_color_scheme(if style.is_dark() {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        });
        provider.set_prefers_contrast(if style.is_high_contrast() {
            gtk::InterfaceContrast::More
        } else {
            gtk::InterfaceContrast::NoPreference
        });
    }
    let style = adw::StyleManager::default();
    apply(provider, &style);
    style.connect_dark_notify(glib::clone!(
        #[weak]
        provider,
        move |style| apply(&provider, style)
    ));
    style.connect_high_contrast_notify(glib::clone!(
        #[weak]
        provider,
        move |style| apply(&provider, style)
    ));
}

/// Where the user's theme file is: `~/.config/shrike/theme.css`.
pub fn theme_path() -> PathBuf {
    glib::user_config_dir().join("shrike").join("theme.css")
}

/// Applies a CSS file above the built-in style and follows changes to it.
///
/// A missing or broken file is never an error: GTK skips what it cannot read, and everything that
/// is not set keeps the system's look.
#[derive(Clone, Debug)]
pub struct ThemeFile {
    inner: Rc<Inner>,
}

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    provider: gtk::CssProvider,
    css: RefCell<String>,
    problems: Rc<Cell<usize>>,
    waiting: Cell<bool>,
    /// Counts the reads. Two can overlap, and the disk may answer the older one last.
    reads: Cell<u64>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
}

impl ThemeFile {
    /// Starts reading and watching the file. The style applies as soon as it is read.
    pub fn watch(display: &gdk::Display, path: &Path) -> Self {
        let provider = gtk::CssProvider::new();
        follow_system(&provider);
        let problems = Rc::new(Cell::new(0));
        provider.connect_parsing_error({
            let problems = problems.clone();
            move |_, section, error| {
                problems.set(problems.get() + 1);
                let line = section.start_location().lines() + 1;
                tracing::warn!(line, %error, "theme file: this part is ignored");
            }
        });
        gtk::style_context_add_provider_for_display(display, &provider, THEME_PRIORITY);
        let inner = Rc::new(Inner {
            path: path.to_owned(),
            provider,
            css: RefCell::default(),
            problems,
            waiting: Cell::new(false),
            reads: Cell::new(0),
            monitors: RefCell::default(),
        });
        inner.start();
        Self { inner }
    }

    /// How many parts of the file could not be understood.
    pub fn problems(&self) -> usize {
        self.inner.problems.get()
    }

    pub fn path(&self) -> &Path {
        &self.inner.path
    }

    /// Whether a theme is in use.
    pub fn is_active(&self) -> bool {
        !self.inner.css.borrow().is_empty()
    }
}

impl Inner {
    fn start(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            this.read().await;
            this.monitor().await;
            // The file may have changed before the monitor was ready.
            this.read().await;
        });
    }

    /// Watches the path itself, which also sees a file that is renamed into place, and the file
    /// behind it when the path is a symbolic link.
    async fn monitor(self: &Rc<Self>) {
        let file = gio::File::for_path(&self.path);
        if let Some(folder) = file.parent() {
            // Without the folder, GIO only looks every few seconds.
            if let Err(error) = folder.make_directory_future(glib::Priority::DEFAULT).await
                && !error.matches(gio::IOErrorEnum::Exists)
            {
                tracing::debug!(%error, "could not create the theme folder");
            }
        }
        let mut files = vec![file.clone()];
        let info = file
            .query_info_future(
                gio::FILE_ATTRIBUTE_STANDARD_SYMLINK_TARGET,
                gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
                glib::Priority::DEFAULT,
            )
            .await;
        // Asking for a target that is not there is an error to GIO.
        let info =
            info.ok().filter(|i| i.has_attribute(gio::FILE_ATTRIBUTE_STANDARD_SYMLINK_TARGET));
        if let Some(target) = info.and_then(|info| info.symlink_target())
            && let Some(folder) = file.parent()
        {
            files.push(folder.resolve_relative_path(target));
        }
        let mut monitors = Vec::new();
        for file in files {
            match file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
                Ok(monitor) => {
                    let weak = Rc::downgrade(self);
                    monitor.connect_changed(move |_, _, _, _| {
                        if let Some(this) = weak.upgrade() {
                            this.read_soon();
                        }
                    });
                    monitors.push(monitor);
                }
                Err(error) => tracing::warn!(%error, "theme changes will need a restart"),
            }
        }
        self.monitors.replace(monitors);
    }

    fn read_soon(self: &Rc<Self>) {
        if self.waiting.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            glib::timeout_future(SETTLE).await;
            this.waiting.set(false);
            // A symbolic link may point somewhere else now.
            this.monitor().await;
            this.read().await;
        });
    }

    async fn read(&self) {
        let file = gio::File::for_path(&self.path);
        let read = self.reads.get() + 1;
        self.reads.set(read);
        let answer = file.load_contents_future().await;
        if self.reads.get() != read {
            return;
        }
        let css = match answer {
            Ok((bytes, _)) if bytes.len() > MAX_BYTES => {
                tracing::warn!("the theme file is too large and is ignored");
                String::new()
            }
            // CSS has the same replacement for a zero byte, and GTK could not take one.
            Ok((bytes, _)) => String::from_utf8_lossy(&bytes).replace('\0', "\u{fffd}"),
            Err(error) => {
                if !error.matches(gio::IOErrorEnum::NotFound) {
                    tracing::warn!(%error, "could not read the theme file");
                }
                String::new()
            }
        };
        if *self.css.borrow() == css {
            return;
        }
        self.problems.set(0);
        self.provider.load_from_string(&css);
        self.css.replace(css);
        tracing::debug!(path = %self.path.display(), problems = self.problems.get(), "theme read");
        palette::invalidate();
    }
}
