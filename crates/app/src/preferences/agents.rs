//! Which agents may use Shrike, what they have changed, and the snapshots from before that.

mod client;
mod connect;
mod snapshots;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use mcp::{Change, ChangeId, Client, ClientId, Loaded};
use model::Reply;
use ui_kit::{LiveData, Saving, Toasts, format};

use self::snapshots::Snapshots;
use super::Tab;
use crate::agents::Agents;

/// Changes that are listed. All of them are kept for a while, but nobody reads that many.
const LISTED: usize = 30;

/// What every part of these pages needs.
#[derive(Clone)]
struct Around {
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    agents: Agents,
    data: LiveData,
    toasts: Toasts,
}

pub(super) fn page(
    dialog: &adw::PreferencesDialog,
    agents: &Agents,
    data: &LiveData,
    toasts: &Toasts,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Agents")
        .name(Tab::Agents.id())
        .icon_name("command-symbolic")
        .build();
    let group = adw::PreferencesGroup::builder()
        .description(
            "Programs that speak MCP, such as Claude Code, can work with your tasks while Shrike \
             is open. Each needs a key from here and does only what you allow. What it reads can \
             go to the company that runs its AI.",
        )
        .build();
    let trouble = adw::ActionRow::builder()
        .title("No agent has access")
        .subtitle("The list of agents cannot be read any more. Add them again.")
        .visible(false)
        .build();
    group.add(&trouble);
    page.add(&group);
    let add = adw::PreferencesGroup::new();
    let button = adw::ButtonRow::builder()
        .title("Add an agent…")
        .start_icon_name("list-add-symbolic")
        .sensitive(false)
        .build();
    button.set_widget_name("agents-add");
    add.add(&button);
    page.add(&add);
    let around = Around {
        dialog: dialog.downgrade(),
        agents: agents.clone(),
        data: data.clone(),
        toasts: toasts.clone(),
    };
    let snapshots = Snapshots::add_to(&page, &around);
    let changes = adw::PreferencesGroup::builder()
        .title("Recent changes")
        .description("Taking one back restores what was there before, also in Wrike.")
        .visible(false)
        .build();
    page.add(&changes);

    button.connect_activated({
        let around = around.clone();
        move |_| around.push(&connect::add(&around))
    });
    let list = Rc::new(List {
        around: around.clone(),
        trouble,
        add: button,
        agents: Rows::new(&group),
        changes: Rows::new(&changes),
        snapshots,
    });
    list.update();
    around.follow(&page, move || list.update());
    page
}

impl Around {
    fn push(&self, page: &adw::NavigationPage) {
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.push_subpage(page);
        }
    }

    fn pop(&self) {
        if let Some(dialog) = self.dialog.upgrade() {
            dialog.pop_subpage();
        }
    }

    fn client(&self, id: ClientId) -> Option<Client> {
        self.agents.host.clients().into_iter().find(|client| client.id == id)
    }

    /// Calls `update` when the agents or their changes are others, for as long as the widget
    /// exists. `update` must not keep the widget alive in a circle.
    fn follow(&self, widget: &impl IsA<gtk::Widget>, update: impl Fn() + 'static) {
        let changed = self.agents.host.subscribe();
        let work = glib::spawn_future_local(async move {
            while changed.recv().await.is_ok() {
                update();
            }
        });
        let work = RefCell::new(Some(work));
        widget.connect_destroy(move |_| {
            if let Some(work) = work.take() {
                work.abort();
            }
        });
    }

    /// Waits until it is saved. It counts already, because the agents are asked for their rules in
    /// memory.
    fn save(&self, reply: Reply<()>) {
        let (toasts, saving) = (self.toasts.clone(), Saving::begin());
        glib::spawn_future_local(async move {
            match reply.await {
                Ok(()) => saving.done(),
                Err(error) => {
                    let text =
                        "This counts only until Shrike is closed, because it could not be saved";
                    toasts.error(&format!("{text}: {error}"));
                    // Whoever took an agent's access away must not find it back unasked.
                    saving.failed(&format!("The rules for agents could not be saved: {error}"));
                }
            }
        });
    }
}

/// A page above the list, with a way back.
fn subpage(title: &str, name: &str, page: &adw::PreferencesPage) -> adw::NavigationPage {
    let view = adw::ToolbarView::builder().content(page).build();
    view.add_top_bar(&adw::HeaderBar::new());
    let page = adw::NavigationPage::new(&view, title);
    page.set_widget_name(name);
    page
}

struct List {
    around: Around,
    trouble: adw::ActionRow,
    add: adw::ButtonRow,
    agents: Rows<ClientId, adw::ActionRow>,
    changes: Rows<ChangeId, ChangeRow>,
    snapshots: Rc<Snapshots>,
}

struct ChangeRow {
    row: adw::ActionRow,
    button: gtk::Button,
}

impl AsRef<adw::ActionRow> for ChangeRow {
    fn as_ref(&self) -> &adw::ActionRow {
        &self.row
    }
}

impl List {
    fn update(&self) {
        let host = &self.around.agents.host;
        let now = self.around.data.clock().timestamp();
        self.trouble.set_visible(host.loaded() == Loaded::Unreadable);
        self.add.set_sensitive(host.loaded() != Loaded::NotYet);

        let clients = host.clients();
        self.agents.show(clients.iter().map(|client| client.id), |id| self.agent_row(id));
        for (client, row) in clients.iter().zip(self.agents.shown.borrow().iter()) {
            let row = &row.1;
            let used = match client.last_used {
                _ if client.is_paused => "Paused".to_owned(),
                Some(then) => format!("Last here {}", format::ago(then, now)),
                None => "Not here yet".to_owned(),
            };
            row.set_title(&client.name);
            row.set_subtitle(&format!("{}\n{used}", client.access.summary()));
        }

        let mut changes = host.changes();
        changes.truncate(LISTED);
        self.changes.group.set_visible(!changes.is_empty());
        self.changes.show(changes.iter().map(|change| change.id), |id| self.change_row(id));
        for (change, row) in changes.iter().zip(self.changes.shown.borrow().iter()) {
            row.1.describe(change, &format::ago(change.at, now));
        }
        self.snapshots.update();
    }

    fn agent_row(&self, id: ClientId) -> adw::ActionRow {
        let row = adw::ActionRow::builder().use_markup(false).activatable(true).build();
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let around = self.around.clone();
        row.connect_activated(move |_| {
            if let Some(page) = client::page(&around, id) {
                around.push(&page);
            }
        });
        row
    }

    fn change_row(&self, id: ChangeId) -> ChangeRow {
        let row = adw::ActionRow::builder().use_markup(false).build();
        let button = gtk::Button::builder().label("Take back").valign(gtk::Align::Center).build();
        row.add_suffix(&button);
        let around = self.around.clone();
        button.connect_clicked(move |button| {
            // A second press while the first one works would only say that it was done already.
            button.set_sensitive(false);
            let reply = around.agents.host.take_back(id);
            let (toasts, saving, button) =
                (around.toasts.clone(), Saving::begin(), button.downgrade());
            glib::spawn_future_local(async move {
                if let Err(error) = reply.await {
                    toasts.error(&format!("Could not take this back: {error}"));
                    if let Some(button) = button.upgrade() {
                        button.set_sensitive(true);
                    }
                }
                saving.done();
            });
        });
        ChangeRow { row, button }
    }
}

impl ChangeRow {
    fn describe(&self, change: &Change, ago: &str) {
        let mut about = format!("{}, {ago}", change.by);
        if change.is_taken_back {
            about.push_str(", taken back");
        }
        self.row.set_title(&change.label);
        self.row.set_subtitle(&about);
        self.button.set_visible(!change.is_taken_back);
    }
}

/// The rows of a group, each for one thing. A row stays while its thing is there, so that the focus
/// does not jump whenever an agent does something.
struct Rows<K, R> {
    group: adw::PreferencesGroup,
    shown: RefCell<Vec<(K, R)>>,
}

impl<K: Copy + PartialEq, R: AsRef<adw::ActionRow>> Rows<K, R> {
    fn new(group: &adw::PreferencesGroup) -> Self {
        Self { group: group.clone(), shown: RefCell::default() }
    }

    fn show(&self, wanted: impl Iterator<Item = K> + Clone, make: impl Fn(K) -> R) {
        let is_same = self.shown.borrow().iter().map(|(key, _)| *key).eq(wanted.clone());
        if is_same {
            return;
        }
        // Whoever goes through the list with the keyboard stays where they are.
        let focus = self.group.root().and_then(|root| root.focus());
        let focus = focus.filter(|focus| focus.is_ancestor(&self.group));
        let mut old = self.shown.take();
        for (_, row) in &old {
            self.group.remove(row.as_ref());
        }
        let mut shown = Vec::new();
        for key in wanted {
            let row = match old.iter().position(|(known, _)| *known == key) {
                Some(at) => old.swap_remove(at).1,
                None => make(key),
            };
            self.group.add(row.as_ref());
            shown.push((key, row));
        }
        self.shown.replace(shown);
        if let Some(focus) = focus.filter(|focus| focus.is_ancestor(&self.group)) {
            focus.grab_focus();
        }
    }
}
