//! The preferences dialog. Every change applies at once.

mod agents;
mod files;
mod spelling;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use model::FolderId;
use ui_kit::{Density, LiveData, Prefs, Saving, Style, ThemeFile, Toasts};

use crate::account::{Account, Person};
use crate::agents::Agents;
use crate::notify::Switches;
use crate::sign_out::Kept;
use crate::updates::Updates;

/// A page of the dialog to open first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Spaces,
    Files,
    Agents,
    Account,
}

impl Tab {
    pub fn id(self) -> &'static str {
        match self {
            Self::Spaces => "spaces",
            Self::Files => "files",
            Self::Agents => "agents",
            Self::Account => "account",
        }
    }
}

pub fn dialog(
    prefs: &Prefs,
    data: &LiveData,
    toasts: &Toasts,
    theme: Option<&ThemeFile>,
    signed_in: Option<&Rc<dyn Account>>,
    updates: &Rc<Updates>,
    agents: &Agents,
) -> adw::PreferencesDialog {
    // Without a height of its own, a narrow window shows a low sheet that hides "Sign out…". In less
    // than this width, six pages have their switcher at the bottom.
    let dialog = adw::PreferencesDialog::builder()
        .search_enabled(false)
        .content_width(900)
        .content_height(560)
        .build();
    dialog.set_widget_name("preferences");
    dialog.add(&appearance(prefs, theme, &spelling::group(data, toasts)));
    dialog.add(&notifications(data, toasts, updates));
    dialog.add(&spaces(data, toasts));
    dialog.add(&files::page(data, toasts));
    dialog.add(&agents::page(&dialog, agents, data, toasts));
    if let Some(signed_in) = signed_in
        && let Some(person) = signed_in.person()
    {
        dialog.add(&account(&person, signed_in));
    }
    dialog
}

fn appearance(
    prefs: &Prefs,
    theme: Option<&ThemeFile>,
    writing: &adw::PreferencesGroup,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Appearance")
        .icon_name("applications-graphics-symbolic")
        .build();
    let group = adw::PreferencesGroup::new();
    let now = prefs.get();
    let style = combo("Style", &["Follow the system", "Light", "Dark"], now.style as u32);
    style.connect_selected_notify({
        let prefs = prefs.clone();
        move |row| {
            let style = match row.selected() {
                1 => Style::Light,
                2 => Style::Dark,
                _ => Style::System,
            };
            prefs.update(|prefs| prefs.style = style);
        }
    });
    let density = combo("Row height", &["Compact", "Comfortable"], now.density as u32);
    density.connect_selected_notify({
        let prefs = prefs.clone();
        move |row| {
            let density = if row.selected() == 1 { Density::Comfortable } else { Density::Compact };
            prefs.update(|prefs| prefs.density = density);
        }
    });
    group.add(&style);
    group.add(&density);
    page.add(&group);
    page.add(writing);

    if let Some(theme) = theme {
        let state = match (theme.is_active(), theme.problems()) {
            (false, _) => "No theme file. The system's colors are used.".to_owned(),
            (true, 0) => "In use. Changes to the file apply at once.".to_owned(),
            (true, n) => format!(
                "In use, but {} could not be read. The rest applies.",
                ui_kit::format::count(n, "part")
            ),
        };
        let group = adw::PreferencesGroup::builder()
            .title("Theme file")
            .description(glib::markup_escape_text(&state))
            .build();
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&short_path(theme.path())))
            .subtitle("CSS with libadwaita's color variables, for example made by matugen")
            .title_selectable(true)
            .build();
        group.add(&row);
        page.add(&group);
    }
    page
}

/// What to hear about on the desktop.
fn notifications(data: &LiveData, toasts: &Toasts, updates: &Rc<Updates>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Notifications")
        .name("notifications")
        .icon_name("preferences-system-notifications-symbolic")
        .build();
    let group = adw::PreferencesGroup::builder()
        .description("Shown on your desktop while Shrike is open.")
        .build();
    let row = |title: &str, subtitle: &str| {
        // Until the saved choice is there, which takes a moment, nothing can be chosen.
        adw::SwitchRow::builder().title(title).subtitle(subtitle).sensitive(false).build()
    };
    let assignments = row("Assignments", "A task is newly assigned to you");
    let mentions = row("Mentions", "A comment mentions you or a group you are in");
    group.add(&assignments);
    group.add(&mentions);
    page.add(&group);
    page.add(&new_versions(updates));

    let (backend, toasts) = (data.backend().clone(), toasts.clone());
    glib::spawn_future_local(async move {
        let saved = Switches::load(&backend).await;
        for (row, is_on) in [(&assignments, saved.assignments), (&mentions, saved.mentions)] {
            row.set_active(is_on);
            row.set_sensitive(true);
        }
        let (first, second) = (assignments.downgrade(), mentions.downgrade());
        let save = move || {
            let (Some(assignments), Some(mentions)) = (first.upgrade(), second.upgrade()) else {
                return;
            };
            let chosen =
                Switches { assignments: assignments.is_active(), mentions: mentions.is_active() };
            let (backend, toasts, saving) = (backend.clone(), toasts.clone(), Saving::begin());
            glib::spawn_future_local(async move {
                if let Err(error) = chosen.save(&backend).await {
                    toasts.error(&format!("Could not save what to notify about: {error}"));
                }
                tracing::debug!(?chosen, "chose what to notify about");
                saving.done();
            });
        };
        assignments.connect_active_notify({
            let save = save.clone();
            move |_| save()
        });
        mentions.connect_active_notify(move |_| save());
    });
    page
}

/// This applies at once and is not a notification of the desktop.
fn new_versions(updates: &Rc<Updates>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().description("Shown in the window.").build();
    let row = adw::SwitchRow::builder()
        .title("New versions")
        .subtitle(
            "Asks GitHub at the start and every 12 hours whether there is one. Nothing about you \
             or your tasks is sent.",
        )
        .active(updates.is_on().unwrap_or(true))
        .build();
    row.set_widget_name("new-versions");
    let updates = updates.clone();
    row.connect_active_notify(move |row| updates.set_on(row.is_active()));
    group.add(&row);
    group
}

/// "~/.config/…" instead of the whole path.
pub fn short_path(path: &Path) -> String {
    match path.strip_prefix(glib::home_dir()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn combo(title: &str, choices: &[&str], selected: u32) -> adw::ComboRow {
    adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(choices))
        .selected(selected)
        .build()
}

/// Who is signed in, and the ways to change that.
fn account(person: &Person, account: &Rc<dyn Account>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Account")
        .name(Tab::Account.id())
        .icon_name("avatar-default-symbolic")
        .build();
    let group = adw::PreferencesGroup::new();
    for (title, text) in
        [("Name", &person.name), ("Company", &person.company), ("Address", &person.host)]
    {
        if text.is_empty() {
            continue;
        }
        let row = adw::ActionRow::builder()
            .title(title)
            .subtitle(glib::markup_escape_text(text))
            .subtitle_selectable(true)
            .css_classes(["property"])
            .build();
        group.add(&row);
    }
    page.add(&group);
    let token = adw::PreferencesGroup::builder()
        .description("The token is in your keyring. You can revoke it in Wrike at any time.")
        .build();
    token.add(&button_row("Enter a new access token", "win.sign-in", None));
    page.add(&token);
    let leave = adw::PreferencesGroup::builder()
        .description(match account.unsent() {
            0 => "Removes the token and all data of this account from this computer.".to_owned(),
            n => format!(
                "Removes the token and all data of this account from this computer, also {} that \
                 Wrike does not have yet.",
                ui_kit::format::count(n, "edit")
            ),
        })
        .build();
    leave.add(&button_row("Sign out…", "win.sign-out", Some("destructive-action")));
    page.add(&leave);
    let (place, kept) = (page.downgrade(), Kept::of(account));
    glib::spawn_future_local(async move {
        if let (Some(kept), Some(page)) = (kept.await, place.upgrade()) {
            page.add(&old_data(kept));
        }
    });
    page
}

/// Whoever closed the message about it finds it here.
fn old_data(kept: Kept) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .description(
            "Old data that could not be opened. It can have edits that Wrike does not have. \
             Delete the folder yourself if you do not need it.",
        )
        .build();
    let row = adw::ActionRow::builder()
        .title(kept.amount())
        .subtitle(glib::markup_escape_text(&kept.path()))
        .subtitle_selectable(true)
        .build();
    let open = gtk::Button::builder().label("Open the folder").valign(gtk::Align::Center).build();
    open.connect_clicked(move |button| kept.open_folder(button.upcast_ref()));
    row.add_suffix(&open);
    group.add(&row);
    group
}

fn button_row(title: &str, action: &str, class: Option<&str>) -> adw::ButtonRow {
    let row = adw::ButtonRow::builder().title(title).build();
    row.set_action_name(Some(action));
    if let Some(class) = class {
        row.add_css_class(class);
    }
    row
}

/// Which spaces to keep here. The rows are the truth while a choice is on its way, because the
/// catalog still has the one before it.
struct Spaces {
    group: adw::PreferencesGroup,
    none_yet: adw::ActionRow,
    rows: RefCell<Vec<(FolderId, adw::SwitchRow)>>,
    /// Choices that the backend has not answered yet.
    waiting: Cell<usize>,
    /// The code changes a row, not the user.
    is_updating: Cell<bool>,
    data: LiveData,
    toasts: Toasts,
}

fn spaces(data: &LiveData, toasts: &Toasts) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Spaces")
        .name(Tab::Spaces.id())
        .icon_name("space-symbolic")
        .build();
    let group = adw::PreferencesGroup::builder()
        .title("Spaces")
        .description(
            "Chosen spaces are kept on this computer and work offline. The tasks of the others \
             are only in Wrike. Folders outside spaces are always kept.",
        )
        .build();
    let none_yet = adw::ActionRow::builder()
        .title("No spaces yet")
        .subtitle("They appear here with the first sync.")
        .build();
    group.add(&none_yet);
    page.add(&group);
    let this = Rc::new(Spaces {
        group,
        none_yet,
        rows: RefCell::default(),
        waiting: Cell::new(0),
        is_updating: Cell::new(false),
        data: data.clone(),
        toasts: toasts.clone(),
    });
    this.update();
    // The subscription keeps it alive as long as the page.
    data.on_catalog(move || this.update()).tie(&page);
    page
}

impl Spaces {
    /// The first sync finds spaces while the dialog is open.
    fn update(self: &Rc<Self>) {
        let catalog = self.data.catalog();
        let mut old = self.rows.take();
        let is_same = old.iter().map(|(id, _)| *id).eq(catalog.spaces.iter().copied());
        let mut rows = Vec::new();
        self.is_updating.set(true);
        for id in &catalog.spaces {
            let Some(space) = catalog.folders.get(id) else { continue };
            let row = match old.iter().position(|(known, _)| known == id) {
                Some(at) => old.remove(at).1,
                None => self.row(),
            };
            row.set_title(&glib::markup_escape_text(&space.title));
            if self.waiting.get() == 0 {
                row.set_active(catalog.synced.contains(id));
            }
            if !is_same {
                // At the end, in the order of the catalog.
                if row.parent().is_some() {
                    self.group.remove(&row);
                }
                self.group.add(&row);
            }
            rows.push((*id, row));
        }
        self.is_updating.set(false);
        for (_, row) in old {
            self.group.remove(&row);
        }
        self.none_yet.set_visible(rows.is_empty());
        self.rows.replace(rows);
    }

    fn row(self: &Rc<Self>) -> adw::SwitchRow {
        let row = adw::SwitchRow::new();
        let weak = Rc::downgrade(self);
        row.connect_active_notify(move |row| {
            if let Some(this) = weak.upgrade()
                && !this.is_updating.get()
            {
                this.choose(row);
            }
        });
        row
    }

    fn choose(self: &Rc<Self>, changed: &adw::SwitchRow) {
        let rows = self.rows.borrow();
        let chosen = rows.iter().filter(|(_, row)| row.is_active()).map(|(id, _)| *id).collect();
        drop(rows);
        self.waiting.set(self.waiting.get() + 1);
        let saving = Saving::begin();
        let reply = self.data.backend().set_synced(chosen);
        let (this, changed) = (self.clone(), changed.clone());
        glib::spawn_future_local(async move {
            let result = reply.await;
            this.waiting.set(this.waiting.get() - 1);
            if let Err(error) = result {
                this.toasts.error(&format!("Could not change what is synced: {error}"));
                this.is_updating.set(true);
                changed.set_active(!changed.is_active());
                this.is_updating.set(false);
            }
            saving.done();
        });
    }
}
