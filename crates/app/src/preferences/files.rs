//! How much space the local copies of files take, and how much they may.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use model::{FileUse, Reply};
use ui_kit::{LiveData, Saving, Toasts, format};

use super::Tab;

/// In bytes.
const LIMITS: [u64; 5] = [100_000_000, 250_000_000, 500_000_000, 1_000_000_000, 2_000_000_000];

/// The rows are the truth while a choice is on its way.
struct Files {
    used: adw::ActionRow,
    limit: adw::ComboRow,
    delete: adw::ButtonRow,
    /// What the rows of `limit` stand for.
    limits: RefCell<Vec<u64>>,
    /// The code changes a row, not the user.
    is_updating: Cell<bool>,
    /// Only the answer to the last request is shown.
    asked: Cell<u32>,
    data: LiveData,
    toasts: Toasts,
}

pub(super) fn page(data: &LiveData, toasts: &Toasts) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Files")
        .name(Tab::Files.id())
        .icon_name("mail-attachment-symbolic")
        .build();
    let space = adw::PreferencesGroup::builder()
        .description(
            "Files on tasks are kept on this computer, so that they open at once and offline. \
             A copy goes by itself 30 days after you last opened it, after 7 days if it is large \
             or was never opened, and earlier when the limit is reached.",
        )
        .build();
    let used = adw::ActionRow::builder()
        .title("Space used")
        .subtitle("Counting…")
        .css_classes(["property"])
        .build();
    used.set_widget_name("files-used");
    // Until the numbers are there, which takes a moment, nothing can be chosen.
    let limit = adw::ComboRow::builder().title("Limit").sensitive(false).build();
    limit.set_widget_name("files-limit");
    space.add(&used);
    space.add(&limit);
    page.add(&space);
    let clean = adw::PreferencesGroup::builder()
        .description(
            "Nothing is deleted in Wrike. Files are downloaded again when you open them, and \
             files that Wrike does not have yet are kept.",
        )
        .build();
    let delete = adw::ButtonRow::builder().title("Delete local copies").sensitive(false).build();
    delete.set_widget_name("files-delete");
    clean.add(&delete);
    page.add(&clean);

    let this = Rc::new(Files {
        used,
        limit,
        delete,
        limits: RefCell::default(),
        is_updating: Cell::new(false),
        asked: Cell::new(0),
        data: data.clone(),
        toasts: toasts.clone(),
    });
    this.follow(this.data.backend().file_use(), "Could not count the files", None);
    let weak = Rc::downgrade(&this);
    this.limit.connect_selected_notify(move |_| {
        if let Some(this) = weak.upgrade()
            && !this.is_updating.get()
        {
            this.choose();
        }
    });
    let weak = Rc::downgrade(&this);
    this.delete.connect_activated(move |_| {
        if let Some(this) = weak.upgrade() {
            this.forget();
        }
    });
    // The rows live as long as the page, and so does what they need.
    page.connect_destroy(move |_| {
        let _keep = &this;
    });
    page
}

impl Files {
    fn choose(self: &Rc<Self>) {
        let chosen = self.limits.borrow().get(self.limit.selected() as usize).copied();
        let Some(bytes) = chosen else { return };
        let reply = self.data.backend().set_file_limit(bytes);
        self.follow(reply, "Could not change the limit", Some(Saving::begin()));
    }

    fn forget(self: &Rc<Self>) {
        // A second press while the first one works would only count again.
        self.delete.set_sensitive(false);
        let reply = self.data.backend().forget_files();
        self.follow(reply, "Could not delete the local copies", Some(Saving::begin()));
    }

    /// Shows the answer. After an error the rows go back to what the backend says.
    fn follow(
        self: &Rc<Self>,
        reply: Reply<FileUse>,
        trouble: &'static str,
        saving: Option<Saving>,
    ) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let answer = match reply.await {
                Ok(now) => Some(now),
                Err(error) => {
                    this.toasts.error(&format!("{trouble}: {error}"));
                    this.data.backend().file_use().await.ok()
                }
            };
            if let Some(saving) = saving {
                saving.done();
            }
            if this.asked.get() == asked {
                match answer {
                    Some(now) => this.show(now),
                    None => this.used.set_subtitle("Unknown. Open the preferences again to retry."),
                }
            }
        });
    }

    fn show(&self, now: FileUse) {
        self.used.set_subtitle(&match now.files {
            0 => "No files".to_owned(),
            n => format!("{}, {}", format::count(n, "file"), format::file_size(now.bytes)),
        });
        let mut limits = LIMITS.to_vec();
        if let Err(place) = limits.binary_search(&now.limit) {
            // Set by an older or newer version. Showing another one would be a lie.
            limits.insert(place, now.limit);
        }
        let selected = limits.iter().position(|bytes| *bytes == now.limit).unwrap_or_default();
        self.is_updating.set(true);
        if *self.limits.borrow() != limits {
            let names: Vec<_> = limits.iter().map(|bytes| limit_name(*bytes)).collect();
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            self.limit.set_model(Some(&gtk::StringList::new(&names)));
            self.limits.replace(limits);
        }
        self.limit.set_selected(selected as u32);
        self.is_updating.set(false);
        self.limit.set_sensitive(true);
        self.delete.set_sensitive(now.files > 0);
    }
}

/// "1 GB", because "1.0 GB" looks measured.
fn limit_name(bytes: u64) -> String {
    match bytes {
        1_000_000_000.. if bytes.is_multiple_of(1_000_000_000) => {
            format!("{} GB", bytes / 1_000_000_000)
        }
        _ => format::file_size(bytes),
    }
}
