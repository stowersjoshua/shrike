//! Edits that are not in Wrike yet, and the ones that need a decision.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{AttentionItem, Edit, SyncPhase};
use ui_kit::{LiveData, Signal, Subscription, empty_state, format};

use crate::local::Item;
use crate::pages::page;

#[derive(Clone, Debug)]
pub struct PendingPage(Rc<Inner>);

#[derive(Debug)]
struct Inner {
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    /// Says that there is nothing, or that it could not be read.
    empty: RefCell<Option<gtk::Widget>>,
    waiting: gtk::Box,
    waiting_text: gtk::Label,
    waiting_why: gtk::Label,
    heading: gtk::Label,
    /// What is on screen. Only what differs is built again, because the user may be reading it.
    cards: RefCell<Vec<(AttentionItem, gtk::Widget)>>,
    data: LiveData,
    open: Signal<Item>,
    /// Counts questions to the backend, whose answers can overtake each other.
    asked: Cell<u64>,
}

impl PendingPage {
    pub fn new(data: &LiveData) -> Self {
        let (root, content) = page("pending");
        let line =
            |class: &str| gtk::Label::builder().xalign(0.0).wrap(true).css_classes([class]).build();
        let waiting = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .visible(false)
            .build();
        let (waiting_text, waiting_why) = (line("heading"), line("dimmed"));
        waiting.append(&waiting_text);
        waiting.append(&waiting_why);
        let heading = line("heading");
        heading.set_visible(false);
        content.append(&waiting);
        content.append(&heading);
        Self(Rc::new(Inner {
            root,
            content,
            empty: RefCell::default(),
            waiting,
            waiting_text,
            waiting_why,
            heading,
            cards: RefCell::default(),
            data: data.clone(),
            open: Signal::new(),
            asked: Cell::new(0),
        }))
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    pub fn on_open(&self, f: impl Fn(Item) + 'static) -> Subscription {
        self.0.open.connect(move |item| f(*item))
    }

    pub fn update(&self) {
        let this = self.0.clone();
        let asked = this.asked.get() + 1;
        this.asked.set(asked);
        let reply = this.data.backend().attention();
        glib::spawn_future_local(async move {
            let items = reply.await;
            if this.asked.get() == asked {
                this.show(items);
            }
        });
    }
}

impl Inner {
    fn show(&self, items: Result<Vec<AttentionItem>, model::BackendError>) {
        let status = self.data.sync();
        let waiting = status.pending;
        self.waiting.set_visible(waiting > 0);
        self.waiting_text
            .set_text(&format!("{} waiting to be sent", format::count(waiting, "edit")));
        self.waiting_why.set_text(&why_waiting(&status.phase, self.data.is_connecting()));
        let (items, empty) = match items {
            Ok(items) if items.is_empty() && waiting == 0 => {
                let text = "Edits that are not sent yet, or that need a decision, are listed here.";
                (items, Some(empty_state("sync-ok-symbolic", "Everything is in Wrike", text)))
            }
            Ok(items) => (items, None),
            Err(error) => {
                let (icon, title) = ("dialog-error-symbolic", "Could not load edits");
                (Vec::new(), Some(empty_state(icon, title, &error.to_string())))
            }
        };
        if let Some(old) = self.empty.replace(empty.map(Cast::upcast)) {
            self.content.remove(&old);
        }
        if let Some(empty) = &*self.empty.borrow() {
            self.content.append(empty);
        }
        self.heading.set_visible(!items.is_empty());
        self.heading.set_text(match items.len() {
            1 => "One needs a decision",
            _ => "These need a decision",
        });
        self.show_cards(items);
        // Whoever came here with the keyboard is on the page as a whole until something is on it,
        // and Tab would lead away from it.
        if self.root.is_focus() {
            self.content.child_focus(gtk::DirectionType::TabForward);
        }
    }

    fn show_cards(&self, items: Vec<AttentionItem>) {
        tracing::debug!(cards = items.len(), "pending edits");
        let mut old = self.cards.take();
        // Where the focus was, so that deciding one after the other works with the keyboard.
        let focused = old.iter().position(|(_, card)| card.focus_child().is_some());
        let mut cards = Vec::new();
        for item in items {
            let known = old.iter().position(|(shown, _)| *shown == item);
            cards.push(match known {
                Some(at) => old.remove(at),
                None => {
                    let card = self.card(&item);
                    (item, card)
                }
            });
        }
        let lost = old.iter().any(|(_, card)| card.focus_child().is_some());
        for (_, card) in old {
            self.content.remove(&card);
        }
        let mut before = self.heading.clone().upcast::<gtk::Widget>();
        for (_, card) in &cards {
            if card.parent().is_none() {
                self.content.insert_child_after(card, Some(&before));
            } else if card.prev_sibling().as_ref() != Some(&before) {
                self.content.reorder_child_after(card, Some(&before));
            }
            before = card.clone();
        }
        if lost && let Some(last) = cards.len().checked_sub(1) {
            let next = &cards[focused.unwrap_or(0).min(last)].1;
            next.child_focus(gtk::DirectionType::TabForward);
        }
        self.cards.replace(cards);
    }

    /// The task or folder, which opens on a click if it is still there.
    fn title(&self, item: &AttentionItem) -> gtk::Widget {
        let title = gtk::Label::builder()
            .label(&item.task_title)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .build();
        let folders = &self.data.catalog().folders;
        let folder = item.edit.folder().filter(|id| folders.contains_key(id)).map(Item::Folder);
        let Some(target) = item.task.map(Item::Task).or(folder) else {
            title.add_css_class("heading");
            return title.upcast();
        };
        let button = gtk::Button::builder()
            .child(&title)
            .halign(gtk::Align::Start)
            .tooltip_text(match target {
                Item::Task(_) => "Open the task",
                Item::Folder(_) => "Open the folder",
            })
            .css_classes(["flat", "heading"])
            .build();
        let open = self.open.clone();
        button.connect_clicked(move |_| open.emit(&target));
        button.upcast()
    }

    fn card(&self, item: &AttentionItem) -> gtk::Widget {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["attention"])
            .build();
        // What Wrike may not even have is named in the card itself.
        let is_new = matches!(item.edit, Edit::CreateTask(_) | Edit::CreateFolder(_));
        if !item.task_title.is_empty() && !is_new {
            card.append(&self.title(item));
        }
        card.append(&ui_detail::problem_card(&self.data, item));
        card.upcast()
    }
}

/// What has to happen before edits are sent.
fn why_waiting(phase: &SyncPhase, is_connecting: bool) -> String {
    match phase {
        _ if is_connecting => "They are sent as soon as there is a connection to Wrike.",
        SyncPhase::Idle | SyncPhase::Syncing { .. } => "They are on their way.",
        SyncPhase::Offline => "You are offline. They are kept, and sent as soon as you are not.",
        SyncPhase::Throttled => "Wrike asked for fewer requests. They are sent in a moment.",
        SyncPhase::NeedsSignIn => "They are kept, and sent once you have entered a new token.",
        SyncPhase::Failed { .. } => "They are kept, and sent as soon as the sync works again.",
    }
    .to_owned()
}
