//! Says that a new version can be installed.
//!
//! The rules are in `docs/adr/2026-12-22-new-versions-are-announced-by-github.md`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use model::{Backend, BackendError, NewVersion};
use serde::{Deserialize, Serialize};
use ui_kit::{Notice, Saving, Signal, Subscription, Toasts};

const KEY: &str = "updates";
const RUNNING: &str = env!("CARGO_PKG_VERSION");
/// `--refresh`, because the list that dnf has can be older than the new version.
const COMMAND: &str = "sudo dnf upgrade --refresh shrike";
const RELEASE: &str = "https://github.com/stowersjoshua/shrike/releases/tag/v";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    is_off: bool,
    skipped: Option<Skipped>,
}

/// A version that the user does not want, as long as they use the one that they had then.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Skipped {
    version: String,
    running: String,
}

impl Saved {
    /// The version that the user knows.
    fn known(&self) -> &str {
        let skipped = self.skipped.as_ref().filter(|skipped| skipped.running == RUNNING);
        skipped.map_or(RUNNING, |skipped| &skipped.version)
    }
}

/// The bar about a new version, and what is behind it.
pub struct Updates {
    backend: Arc<dyn Backend>,
    toasts: Toasts,
    notice: Notice,
    /// `None` until it was read.
    saved: RefCell<Option<Saved>>,
    found: RefCell<Option<NewVersion>>,
    /// Waiting for a new version. Ending it ends the asking.
    waiting: RefCell<Option<glib::JoinHandle<()>>>,
    changed: Signal<()>,
    is_ended: Cell<bool>,
}

impl Updates {
    pub fn new(backend: Arc<dyn Backend>, toasts: Toasts) -> Rc<Self> {
        let notice = Notice::new();
        notice.widget().set_widget_name("new-version");
        Rc::new(Self {
            backend,
            toasts,
            notice,
            saved: RefCell::default(),
            found: RefCell::default(),
            waiting: RefCell::default(),
            changed: Signal::new(),
            is_ended: Cell::new(false),
        })
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.notice.widget()
    }

    /// Reads what the user chose, and begins to wait for a new version. Call it once.
    pub fn start(self: &Rc<Self>) {
        let reply = self.backend.load_local(KEY.to_owned());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let saved = match reply.await {
                Ok(None) => Ok(Saved::default()),
                Ok(Some(text)) => serde_json::from_str(&text).map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            let saved = saved.unwrap_or_else(|error| {
                tracing::warn!(%error, "could not load what to do about new versions");
                // The user may have switched it off, so do not ask.
                Saved { is_off: true, skipped: None }
            });
            if let Some(this) = weak.upgrade().filter(|this| !this.is_ended.get()) {
                this.saved.replace(Some(saved));
                this.wait();
                this.changed.emit(&());
            }
        });
    }

    /// The window is gone.
    pub fn end(&self) {
        self.is_ended.set(true);
        self.stop();
    }

    fn stop(&self) {
        if let Some(waiting) = self.waiting.take() {
            waiting.abort();
        }
    }

    /// Whether to ask at all. `None` until it is known.
    pub fn is_on(&self) -> Option<bool> {
        self.saved.borrow().as_ref().map(|saved| !saved.is_off)
    }

    /// Whether there is something to show.
    pub fn has_new(&self) -> bool {
        self.found.borrow().is_some()
    }

    /// There is a new version or no longer one, or the user chose something.
    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.changed.connect(move |()| f())
    }

    pub fn set_on(self: &Rc<Self>, is_on: bool) {
        self.change(|saved| {
            saved.is_off = !is_on;
            // Whoever switches it on again wants to know.
            saved.skipped = None;
        });
    }

    /// Applies at once, and is saved for the next start.
    fn change(self: &Rc<Self>, f: impl FnOnce(&mut Saved)) {
        let mut saved = self.saved.borrow().clone().unwrap_or_default();
        f(&mut saved);
        let text = serde_json::to_string(&saved);
        self.saved.replace(Some(saved));
        self.found.take();
        self.notice.hide();
        self.wait();
        self.changed.emit(&());
        let (saving, toasts) = (Saving::begin(), self.toasts.clone());
        let reply = text
            .map_err(|error| BackendError::Storage(error.to_string()))
            .map(|text| self.backend.save_local(KEY.to_owned(), text));
        glib::spawn_future_local(async move {
            let done = match reply {
                Ok(reply) => reply.await,
                Err(error) => Err(error),
            };
            if let Err(error) = done {
                toasts.error(&format!("Could not save what to do about new versions: {error}"));
            }
            saving.done();
        });
    }

    fn wait(self: &Rc<Self>) {
        self.stop();
        let saved = self.saved.borrow();
        let Some(saved) = saved.as_ref().filter(|saved| !saved.is_off) else { return };
        let mut known = saved.known().to_owned();
        let weak = Rc::downgrade(self);
        let backend = self.backend.clone();
        self.waiting.replace(Some(glib::spawn_future_local(async move {
            // It fails only when the backend is closed.
            while let Ok(new) = backend.newer_version(known).await {
                let Some(this) = weak.upgrade() else { return };
                known = new.number.clone();
                let text = format!("Shrike {} is available", new.number);
                this.notice.show(&text, Some(("What's new", "win.new-version")));
                this.found.replace(Some(new));
                this.changed.emit(&());
            }
        })));
    }

    /// Says what is new and how to get it.
    pub fn show(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        let Some(new) = self.found.borrow().clone() else { return };
        let dialog = adw::AlertDialog::builder()
            .heading(format!("Shrike {} is available", new.number))
            .body(new.summary)
            .extra_child(&how_to_install(&new.number))
            .build();
        dialog.set_widget_name("new-version-dialog");
        dialog.add_responses(&[
            ("skip", "Skip this version"),
            ("later", "Later"),
            ("copy", "Copy command"),
        ]);
        dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("copy"));
        dialog.set_close_response("later");
        let (this, window) = (self.clone(), window.clone());
        glib::spawn_future_local(async move {
            match dialog.choose_future(Some(&window)).await.as_str() {
                "skip" => this.change(|saved| {
                    saved.skipped =
                        Some(Skipped { version: new.number, running: RUNNING.to_owned() });
                }),
                "copy" => {
                    window.clipboard().set_text(COMMAND);
                    this.notice.hide();
                    this.toasts.info("Copied. Paste it into a terminal.");
                }
                // It comes back with the next start, and is in the palette until then.
                _ => this.notice.hide(),
            }
        });
    }
}

fn how_to_install(number: &str) -> gtk::Widget {
    let label = |text: &str| {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .build()
    };
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.append(&label(&format!(
        "You have {RUNNING}. This command in a terminal installs the new version. Then close \
         Shrike and start it again."
    )));
    let command = label(COMMAND);
    command.add_css_class("command");
    content.append(&command);
    let link = gtk::LinkButton::builder()
        .uri(format!("{RELEASE}{number}"))
        .label("All changes on GitHub")
        .halign(gtk::Align::Center)
        .build();
    link.set_tooltip_text(None);
    content.append(&link);
    content.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skipped_version_counts_only_for_the_version_that_was_running() {
        let skipped = |running: &str| Saved {
            is_off: false,
            skipped: Some(Skipped { version: "99.0.0".to_owned(), running: running.to_owned() }),
        };
        assert_eq!(skipped(RUNNING).known(), "99.0.0");
        assert_eq!(skipped("0.0.1").known(), RUNNING);
        assert_eq!(Saved::default().known(), RUNNING);
    }
}
