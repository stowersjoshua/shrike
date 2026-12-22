//! What was open lately, and the frame of such small pages.

use gtk::glib;
use gtk::prelude::*;
use ui_kit::{LiveData, Signal, Subscription, empty_state};

use crate::local::{Item, Local};

/// A page of the application itself, which scrolls and is not wider than one can read.
pub fn page(name: &str) -> (gtk::ScrolledWindow, gtk::Box) {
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
    data: LiveData,
    open: Signal<Item>,
}

impl RecentPage {
    pub fn new(local: &Local, data: &LiveData) -> Self {
        let (root, content) = page("recent");
        Self { root, content, local: local.clone(), data: data.clone(), open: Signal::new() }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn on_open(&self, f: impl Fn(Item) + 'static) -> Subscription {
        self.open.connect(move |item| f(*item))
    }

    pub fn update(&self) {
        clear(&self.content);
        let recent = self.local.recent(&self.data.catalog());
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
