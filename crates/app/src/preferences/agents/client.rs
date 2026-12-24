//! What one agent may see and change.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use mcp::{Access, Client, ClientId, Kind, Rule};
use model::{Catalog, FolderId};
use ui_kit::{Pick, Saving, folder_picker, places, pop_at};

use super::{Around, connect, subpage};

const RULES: [(&str, Rule); 3] =
    [("Never", Rule::Never), ("Ask me", Rule::Ask), ("Allow", Rule::Allow)];
/// Changes in an hour. The last choice is no limit.
const LIMITS: [u32; 6] = [10, 30, 100, 300, 1000, 3000];

/// Everything of it applies at once. `None` if there is no such agent any more.
pub(super) fn page(around: &Around, id: ClientId) -> Option<adw::NavigationPage> {
    let client = around.client(id)?;
    let form = Form { around: around.clone(), id };
    let page = adw::PreferencesPage::new();
    page.add(&form.identity(&client));
    page.add(&form.sight(&client.access));
    page.add(&form.rules(&client.access));
    page.add(&form.limits(&client.access));
    page.add(&form.ending());
    let page = subpage(&client.name, "agent", &page);
    Some(page)
}

/// Which list of folders of an agent.
#[derive(Clone, Copy)]
struct Folders {
    get: fn(&Access) -> &Option<Vec<FolderId>>,
    set: fn(&mut Access) -> &mut Option<Vec<FolderId>>,
    /// What it means that none is chosen.
    none: &'static str,
}

#[derive(Clone)]
struct Form {
    around: Around,
    id: ClientId,
}

impl Form {
    fn change(&self, change: impl FnOnce(&mut Client)) {
        self.around.save(self.around.agents.host.change(self.id, change));
    }

    fn identity(&self, client: &Client) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::new();
        let name = adw::EntryRow::builder()
            .title("Name")
            .text(&client.name)
            .show_apply_button(true)
            .build();
        name.connect_apply({
            let this = self.clone();
            move |row| {
                let name = row.text().trim().to_owned();
                if !name.is_empty() {
                    this.change(|client| client.name = name);
                } else if let Some(client) = this.around.client(this.id) {
                    row.set_text(&client.name);
                }
            }
        });
        let paused = adw::SwitchRow::builder()
            .title("Paused")
            .subtitle("It stays in the list, but gets no answers")
            .active(client.is_paused)
            .build();
        paused.set_widget_name("agent-paused");
        paused.connect_active_notify({
            let this = self.clone();
            move |row| {
                let is_paused = row.is_active();
                this.change(|client| client.is_paused = is_paused);
            }
        });
        group.add(&name);
        group.add(&paused);
        group
    }

    fn sight(&self, access: &Access) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("What it may see")
            .description(
                "The names of people, statuses and custom fields of your account are always \
                 visible to it.",
            )
            .build();
        let folders = Folders {
            get: |access| &access.folders,
            set: |access| &mut access.folders,
            none: "None yet, so it sees no tasks",
        };
        self.add_folders(&group, access, "Only some folders", "agent-sees", folders);
        for (title, subtitle, is_on, set) in [
            (
                "Only tasks assigned to me",
                "",
                access.only_mine,
                (|access, on| access.only_mine = on) as fn(&mut Access, bool),
            ),
            ("Descriptions", "", access.descriptions, |access, on| access.descriptions = on),
            ("Comments", "", access.comments, |access, on| access.comments = on),
            ("Files", "Names and contents", access.files, |access, on| access.files = on),
            ("Custom fields", "", access.fields, |access, on| access.fields = on),
        ] {
            group.add(&self.switch(title, subtitle, is_on, set));
        }
        group
    }

    fn rules(&self, access: &Access) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("What it may change")
            .description("With “Ask me”, Shrike shows you each change before it is made.")
            .build();
        let names: Vec<&str> = RULES.iter().map(|(name, _)| *name).collect();
        for kind in Kind::ALL {
            let now = access.rule(kind);
            let at = RULES.iter().position(|(_, rule)| *rule == now).unwrap_or_default();
            let row = super::super::combo(kind.title(), &names, at as u32);
            row.set_subtitle(kind.note());
            row.set_widget_name(&format!("agent-rule-{kind:?}").to_lowercase());
            let this = self.clone();
            row.connect_selected_notify(move |row| {
                let Some((_, rule)) = RULES.get(row.selected() as usize) else { return };
                this.change(|client| {
                    client.access.rules.insert(kind, *rule);
                });
            });
            group.add(&row);
        }
        group
    }

    fn limits(&self, access: &Access) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Limits for changes")
            .description("Within what it may see.")
            .build();
        let folders = Folders {
            get: |access| &access.change_folders,
            set: |access| &mut access.change_folders,
            none: "None yet, so it changes nothing",
        };
        self.add_folders(&group, access, "Only in some folders", "agent-changes", folders);
        group.add(&self.switch(
            "Only tasks assigned to me",
            "",
            access.change_only_mine,
            |access, on| access.change_only_mine = on,
        ));
        let mut names: Vec<String> = LIMITS.iter().map(ToString::to_string).collect();
        names.push("No limit".to_owned());
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        // The next larger one, if somebody has changed the file by hand.
        let at = access.per_hour.map_or(LIMITS.len(), |limit| {
            LIMITS.iter().position(|choice| *choice >= limit).unwrap_or(LIMITS.len() - 1)
        });
        let row = super::super::combo("Changes in an hour", &names, at as u32);
        row.set_subtitle("Stops an agent that has lost its way");
        let this = self.clone();
        row.connect_selected_notify(move |row| {
            let limit = LIMITS.get(row.selected() as usize).copied();
            this.change(|client| client.access.per_hour = limit);
        });
        group.add(&row);
        group
    }

    fn switch(
        &self,
        title: &str,
        subtitle: &str,
        is_on: bool,
        set: fn(&mut Access, bool),
    ) -> adw::SwitchRow {
        let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(is_on).build();
        let this = self.clone();
        row.connect_active_notify(move |row| {
            let is_on = row.is_active();
            this.change(|client| set(&mut client.access, is_on));
        });
        row
    }

    /// A switch, and the folders below it. Choosing none is not the same as choosing all, because
    /// taking away the last one must not show the agent everything.
    fn add_folders(
        &self,
        group: &adw::PreferencesGroup,
        access: &Access,
        title: &str,
        name: &str,
        which: Folders,
    ) {
        let chosen = (which.get)(access);
        let some = adw::SwitchRow::builder().title(title).active(chosen.is_some()).build();
        some.set_widget_name(name);
        let list = adw::ActionRow::builder()
            .title("Folders")
            .use_markup(false)
            .subtitle_lines(0)
            .activatable(true)
            .visible(chosen.is_some())
            .css_classes(["property"])
            .build();
        list.set_widget_name(&format!("{name}-folders"));
        list.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let describe = {
            let (list, data) = (list.downgrade(), self.around.data.clone());
            Rc::new(move |chosen: &[FolderId]| {
                if let Some(list) = list.upgrade() {
                    list.set_subtitle(&names(&data.catalog(), chosen, which.none));
                }
            })
        };
        describe(chosen.as_deref().unwrap_or_default());
        // Comes back when the switch is turned on again.
        let last = Rc::new(Cell::new(chosen.clone().unwrap_or_default()));
        some.connect_active_notify({
            let (this, last, list) = (self.clone(), last.clone(), list.downgrade());
            move |row| {
                let chosen = last.take();
                last.set(chosen.clone());
                let is_on = row.is_active();
                this.change(|client| *(which.set)(&mut client.access) = is_on.then_some(chosen));
                if let Some(list) = list.upgrade() {
                    list.set_visible(is_on);
                }
            }
        });
        list.connect_activated({
            let this = self.clone();
            move |row| {
                let chosen = last.take();
                last.set(chosen.clone());
                let (this, last, describe) = (this.clone(), last.clone(), describe.clone());
                let catalog = this.around.data.catalog();
                let picker = folder_picker(&catalog, chosen, Pick::Many, move |chosen| {
                    let chosen = chosen.to_vec();
                    describe(&chosen);
                    last.set(chosen.clone());
                    this.change(|client| *(which.set)(&mut client.access) = Some(chosen));
                });
                pop_at(&picker, row, None);
            }
        });
        group.add(&some);
        group.add(&list);
    }

    fn ending(&self) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .description("With a new key, the one before no longer works.")
            .build();
        let renew = adw::ButtonRow::builder().title("Make a new key").build();
        renew.set_widget_name("agent-renew");
        renew.connect_activated({
            let this = self.clone();
            move |row| this.renew(row)
        });
        let remove = adw::ButtonRow::builder().title("Remove this agent").build();
        remove.add_css_class("destructive-action");
        remove.set_widget_name("agent-remove");
        remove.connect_activated({
            let this = self.clone();
            move |_| {
                this.around.save(this.around.agents.host.remove(this.id));
                this.around.pop();
            }
        });
        group.add(&renew);
        group.add(&remove);
        group
    }

    fn renew(&self, row: &adw::ButtonRow) {
        row.set_sensitive(false);
        let (this, row, saving) = (self.clone(), row.clone(), Saving::begin());
        let reply = this.around.agents.host.renew(this.id);
        glib::spawn_future_local(async move {
            match reply.await {
                Ok(key) => {
                    this.around.pop();
                    this.around.push(&connect::show_key(&this.around, this.id, &key));
                }
                Err(error) => {
                    this.around.toasts.error(&format!("Could not make a new key: {error}"));
                }
            }
            row.set_sensitive(true);
            saving.done();
        });
    }
}

/// One on each line, with the way to it. A folder that is gone keeps its place in the list: it can
/// come back from the recycle bin.
fn names(catalog: &Catalog, chosen: &[FolderId], none: &str) -> String {
    if chosen.is_empty() {
        return none.to_owned();
    }
    let name = |id: &FolderId| match catalog.folders.contains_key(id) {
        true => places::path(catalog, *id),
        false => "A folder that is not here any more".to_owned(),
    };
    chosen.iter().map(name).collect::<Vec<_>>().join("\n")
}
