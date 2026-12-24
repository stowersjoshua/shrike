//! Agents of the user, as far as the window has to do with them: when they can come in, and the
//! questions about what they want to do. The rest is in the crate `mcp`.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};
use mcp::{Data, Host, Question, Surroundings};
use model::Backend;
use ui_kit::{Clock, first_weekday};

use crate::APP_ID;
use crate::notify::SHOW_WINDOW;

/// There is at most one question on the desktop.
const NOTIFICATION: &str = "agent-question";
/// More than this is not read, and the list scrolls.
const TALLEST_LIST: i32 = 260;

/// Who may come in, and how they find the way.
#[derive(Clone, Debug)]
pub struct Agents {
    pub host: Host,
    /// Whose tasks they reach.
    pub data: Data,
    /// What an agent has to start.
    pub program: PathBuf,
}

impl Agents {
    /// Nobody can come in before [`Self::start`].
    pub fn new(backend: Arc<dyn Backend>, data: Data) -> Self {
        let clock = Clock::system();
        let around = Surroundings {
            now: Arc::new(move || clock.now()),
            first_weekday: first_weekday(),
            fixed_key: None,
        };
        Self { host: Host::new(backend, around), data, program: this_program() }
    }

    /// Lets them in as soon as it is known who may.
    pub fn start(&self) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = this.host.load().await {
                return tracing::warn!(%error, "could not read which agents have access");
            }
            let Some(place) = mcp::socket(this.data) else {
                return tracing::warn!(
                    "there is no directory for sockets, so no agent can connect"
                );
            };
            if let Err(error) = this.host.listen(place) {
                tracing::warn!(%error, "no agent can connect");
            }
        });
    }
}

fn this_program() -> PathBuf {
    let path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("shrike"));
    // An update has replaced the file. The new one is in the same place.
    match path.to_str().and_then(|path| path.strip_suffix(" (deleted)")) {
        Some(path) => PathBuf::from(path),
        None => path,
    }
}

/// Shows the questions in this window, one after the other, for as long as it exists.
pub(crate) fn show_questions(window: &adw::ApplicationWindow, host: &Host) {
    let questions = host.questions();
    let place = window.downgrade();
    let work = glib::spawn_future_local(async move {
        while let Ok(question) = questions.recv().await {
            if question.is_over() {
                // The agent has gone while another question was open.
                continue;
            }
            let Some(window) = place.upgrade().filter(WidgetExt::is_visible) else {
                // The program is ending, and nobody will answer.
                question.answer(false);
                continue;
            };
            ask(&window, &question).await;
        }
    });
    let work = RefCell::new(Some(work));
    window.connect_destroy(move |_| {
        if let Some(work) = work.take() {
            work.abort();
        }
    });
}

async fn ask(window: &adw::ApplicationWindow, question: &Question) {
    let dialog = adw::AlertDialog::builder()
        .heading(format!("Allow {} to do this?", one_line(&question.by)))
        .body_use_markup(false)
        .body(&question.label)
        .build();
    dialog.set_widget_name("agent-question");
    if !question.details.is_empty() {
        dialog.set_extra_child(Some(&details(&question.details)));
    }
    dialog.add_responses(&[("no", "Do not allow"), ("yes", "Allow")]);
    // It comes while the user may be typing, so the key they press next must not allow anything.
    dialog.set_default_response(Some("no"));
    dialog.set_close_response("no");
    let app = window.application();
    if !window.is_active()
        && let Some(app) = &app
    {
        let notification =
            gio::Notification::new(&format!("{} has a question", one_line(&question.by)));
        notification.set_icon(&gio::ThemedIcon::new(APP_ID));
        notification.set_default_action(&format!("app.{SHOW_WINDOW}"));
        app.send_notification(Some(NOTIFICATION), &notification);
    }
    // The agent can give up, and then there is nothing to decide any more.
    let given_up = glib::spawn_future_local({
        let (over, dialog) = (question.over(), dialog.downgrade());
        async move {
            over.await;
            if let Some(dialog) = dialog.upgrade() {
                dialog.force_close();
            }
        }
    });
    let answer = dialog.choose_future(Some(window)).await;
    given_up.abort();
    question.answer(answer == "yes");
    if let Some(app) = app {
        app.withdraw_notification(NOTIFICATION);
    }
}

/// What exactly will change. Texts of others can be in it, so it is never markup.
fn details(lines: &[String]) -> gtk::Widget {
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["agent-details"])
        .build();
    for line in lines {
        let label = gtk::Label::builder()
            .label(line)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .build();
        list.append(&label);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(TALLEST_LIST)
        .child(&list)
        .css_classes(["card"])
        .build();
    scroller.upcast()
}

fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    words.filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}
