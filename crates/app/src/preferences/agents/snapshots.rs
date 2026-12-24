//! The copies of the local data that an agent can put things back from.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use model::{BackendError, Snapshot, SnapshotId, TakenBy};
use ui_kit::{Saving, format};

use super::{Around, Rows};

pub(super) struct Snapshots {
    around: Around,
    rows: Rows<SnapshotId, adw::ActionRow>,
    take: adw::ButtonRow,
    /// Only the last answer is shown.
    asked: Cell<u32>,
    /// It is said once, and not again whenever an agent does something.
    has_failed: Cell<bool>,
}

impl Snapshots {
    pub fn add_to(page: &adw::PreferencesPage, around: &Around) -> Rc<Self> {
        let group = adw::PreferencesGroup::builder()
            .title("Snapshots")
            .description(
                "Copies of what Shrike has on this computer. If something is broken, tell an agent \
                 to put it back from one. Shrike takes one before the first change of an agent on a \
                 day. The last ten of these are kept, and the last ten that agents take. Yours stay \
                 until you delete them.",
            )
            .build();
        page.add(&group);
        let last = adw::PreferencesGroup::new();
        let take = adw::ButtonRow::builder()
            .title("Take a snapshot")
            .start_icon_name("list-add-symbolic")
            .build();
        take.set_widget_name("snapshot-take");
        last.add(&take);
        page.add(&last);
        let this = Rc::new(Self {
            around: around.clone(),
            rows: Rows::new(&group),
            take,
            asked: Cell::new(0),
            has_failed: Cell::new(false),
        });
        let weak = Rc::downgrade(&this);
        this.take.connect_activated(move |_| {
            if let Some(this) = weak.upgrade() {
                this.take();
            }
        });
        this
    }

    pub fn update(self: &Rc<Self>) {
        let asked = self.asked.get() + 1;
        self.asked.set(asked);
        let this = Rc::downgrade(self);
        let reply = self.around.data.backend().snapshots();
        glib::spawn_future_local(async move {
            let all = reply.await;
            let Some(this) = this.upgrade().filter(|this| this.asked.get() == asked) else {
                return;
            };
            match all {
                Ok(all) => {
                    this.has_failed.set(false);
                    this.show(&all);
                }
                Err(error) if !this.has_failed.replace(true) => {
                    this.around.toasts.error(&format!("Could not read the snapshots: {error}"));
                }
                Err(_) => {}
            }
        });
    }

    fn show(self: &Rc<Self>, all: &[Snapshot]) {
        let now = self.around.data.clock().timestamp();
        self.rows.show(all.iter().map(|one| one.id), |id| self.row(id));
        for (one, (_, row)) in all.iter().zip(self.rows.shown.borrow().iter()) {
            let taken = format::ago(one.taken, now);
            row.set_title(&title(one));
            // A label can say anything, so also say whose it is.
            let by = match (one.by, one.label.trim().is_empty()) {
                (TakenBy::Agent, false) => "By an agent, ",
                _ => "",
            };
            row.set_subtitle(&format!("{by}{}, {taken}", format::file_size(one.bytes)));
        }
    }

    fn row(self: &Rc<Self>, id: SnapshotId) -> adw::ActionRow {
        let row = adw::ActionRow::builder().use_markup(false).build();
        let button = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Delete this snapshot")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        row.add_suffix(&button);
        let this = Rc::downgrade(self);
        button.connect_clicked(move |button| {
            if let Some(this) = this.upgrade() {
                this.delete(id, button);
            }
        });
        row
    }

    fn take(self: &Rc<Self>) {
        // A second press while the first one works would only take the same once more.
        self.take.set_sensitive(false);
        let (this, saving) = (self.clone(), Saving::begin());
        glib::spawn_future_local(async move {
            let backend = this.around.data.backend();
            let taken = match backend.was_synced().await {
                Ok(true) => backend.take_snapshot(String::new(), TakenBy::User).await.err(),
                Ok(false) => Some(BackendError::Invalid(
                    "Shrike does not have everything yet. Try again after the first \
                     synchronization."
                        .to_owned(),
                )),
                Err(error) => Some(error),
            };
            if let Some(error) = taken {
                this.around.toasts.error(&format!("Could not take a snapshot: {error}"));
            }
            saving.done();
            this.take.set_sensitive(true);
            // Also a page that was opened meanwhile.
            this.around.agents.host.tell();
        });
    }

    fn delete(self: &Rc<Self>, id: SnapshotId, button: &gtk::Button) {
        let question = adw::AlertDialog::builder()
            .heading("Delete this snapshot?")
            .body("Nothing can be put back from it any more. Your tasks stay as they are.")
            .build();
        question.set_widget_name("snapshot-delete");
        question.add_responses(&[("cancel", "Cancel"), ("delete", "Delete")]);
        question.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        question.set_default_response(Some("cancel"));
        question.set_close_response("cancel");
        let (this, button) = (self.clone(), button.clone());
        glib::spawn_future_local(async move {
            if question.choose_future(Some(&button)).await != "delete" {
                return;
            }
            let saving = Saving::begin();
            let reply = this.around.data.backend().delete_snapshot(id);
            if let Err(error) = reply.await {
                this.around.toasts.error(&format!("Could not delete the snapshot: {error}"));
            }
            saving.done();
            this.around.agents.host.tell();
        });
    }
}

fn title(one: &Snapshot) -> String {
    let label = one.label.split_whitespace().collect::<Vec<_>>().join(" ");
    match (one.by, label.is_empty()) {
        (_, false) => label,
        (TakenBy::User, _) => "Taken by you".to_owned(),
        (TakenBy::Agent, _) => "Taken by an agent".to_owned(),
        (TakenBy::Itself, _) => "Before a change by an agent".to_owned(),
    }
}
