//! Two small pages that belong to the application itself: recent items and pending edits.

use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{AttentionItem, Problem, Resolution};
use ui_kit::{LiveData, Signal, Subscription, Toasts, empty_state, format};

use crate::local::{Item, Local};

fn page(name: &str) -> (gtk::ScrolledWindow, gtk::Box) {
    let content =
        gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["page"]).build();
    let clamp = adw::Clamp::builder().child(&content).maximum_size(760).build();
    let root = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["view-area"])
        .build();
    root.set_widget_name(name);
    (root, content)
}

fn clear(content: &gtk::Box) {
    while let Some(old) = content.first_child() {
        content.remove(&old);
    }
}

/// What was open lately.
#[derive(Clone, Debug)]
pub struct RecentPage {
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    local: Local,
    open: Signal<Item>,
}

impl RecentPage {
    pub fn new(local: &Local) -> Self {
        let (root, content) = page("recent");
        Self { root, content, local: local.clone(), open: Signal::new() }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn on_open(&self, f: impl Fn(Item) + 'static) -> Subscription {
        self.open.connect(move |item| f(*item))
    }

    pub fn update(&self) {
        clear(&self.content);
        let recent = self.local.recent();
        if recent.is_empty() {
            self.content.append(&empty_state(
                "recent-symbolic",
                "Nothing yet",
                "Tasks and folders you open are listed here.",
            ));
            return;
        }
        let list = gtk::ListBox::builder()
            .css_classes(["boxed-list"])
            .selection_mode(gtk::SelectionMode::None)
            .build();
        for visit in recent {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&visit.title))
                .subtitle(glib::markup_escape_text(&visit.location))
                .activatable(true)
                .build();
            adw::prelude::ActionRowExt::add_prefix(
                &row,
                &gtk::Image::from_icon_name(match visit.item {
                    Item::Folder(_) => "project-symbolic",
                    Item::Task(_) => "object-select-symbolic",
                }),
            );
            let open = self.open.clone();
            adw::prelude::ActionRowExt::connect_activated(&row, move |_| open.emit(&visit.item));
            list.append(&row);
        }
        self.content.append(&list);
    }
}

/// Edits that are not in Wrike yet, and the ones that need a decision.
#[derive(Clone, Debug)]
pub struct PendingPage {
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    data: LiveData,
    toasts: Toasts,
    open: Signal<Item>,
}

impl PendingPage {
    pub fn new(data: &LiveData, toasts: &Toasts) -> Self {
        let (root, content) = page("pending");
        Self { root, content, data: data.clone(), toasts: toasts.clone(), open: Signal::new() }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn on_open(&self, f: impl Fn(Item) + 'static) -> Subscription {
        self.open.connect(move |item| f(*item))
    }

    pub fn update(&self) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let items = this.data.backend().attention().await;
            clear(&this.content);
            match items {
                Ok(items) => this.show(items),
                Err(error) => {
                    let text = error.to_string();
                    let page = empty_state("dialog-error-symbolic", "Could not load edits", &text);
                    this.content.append(&page);
                }
            }
        });
    }

    fn show(&self, items: Vec<AttentionItem>) {
        let pending = self.data.sync().pending;
        if items.is_empty() && pending == 0 {
            self.content.append(&empty_state(
                "sync-ok-symbolic",
                "Everything is in Wrike",
                "Edits that are not sent yet, or that need a decision, are listed here.",
            ));
            return;
        }
        if pending > 0 {
            let text = format!("{} waiting to be sent", format::count(pending, "edit"));
            let label =
                gtk::Label::builder().label(text).xalign(0.0).css_classes(["dimmed"]).build();
            self.content.append(&label);
        }
        if items.is_empty() {
            return;
        }
        let heading = gtk::Label::builder()
            .label("Needs a decision")
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        self.content.append(&heading);
        for item in items {
            self.content.append(&self.card(item));
        }
    }

    fn card(&self, item: AttentionItem) -> gtk::Widget {
        let (text, mine, discard) = match &item.problem {
            Problem::Conflict { mine, theirs } => (
                format!("Also changed in Wrike.\nYours: {mine}\nIn Wrike: {theirs}"),
                Some("Keep mine"),
                "Use theirs",
            ),
            Problem::Rejected { message } => {
                (format!("Wrike refused this edit: {message}"), Some("Try again"), "Discard")
            }
            Problem::TaskGone => {
                ("The task was deleted in Wrike.".to_owned(), None, "Discard my edit")
            }
            Problem::MaybeSent => (
                "This comment may have been sent already. Sending it again could notify people twice."
                    .to_owned(),
                Some("Send again"),
                "Do not send",
            ),
        };
        let title = gtk::Button::builder()
            .label(&item.task_title)
            .halign(gtk::Align::Start)
            .css_classes(["flat", "heading"])
            .sensitive(item.task.is_some())
            .build();
        if let Some(task) = item.task {
            let open = self.open.clone();
            title.connect_clicked(move |_| open.emit(&Item::Task(task)));
        }
        let text = gtk::Label::builder().label(text).wrap(true).xalign(0.0).build();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let choices = [(mine, Resolution::UseMine), (Some(discard), Resolution::Discard)];
        for (label, how) in choices {
            let Some(label) = label else { continue };
            let button = gtk::Button::with_label(label);
            let this = Rc::new(self.clone());
            let id = item.id;
            button.connect_clicked(move |button| {
                button.set_sensitive(false);
                let this = this.clone();
                let button = button.clone();
                glib::spawn_future_local(async move {
                    if let Err(error) = this.data.backend().resolve(id, how).await {
                        this.toasts.error(&format!("That did not work: {error}"));
                        button.set_sensitive(true);
                    }
                    // The list updates when the backend reports the new number.
                });
            });
            buttons.append(&button);
        }
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["card", "attention"])
            .build();
        card.append(&title);
        card.append(&text);
        card.append(&buttons);
        card.upcast()
    }
}
