//! The preferences dialog. Every change applies at once.

use std::path::Path;

use adw::prelude::*;
use gtk::glib;
use model::FolderId;
use ui_kit::{Density, LiveData, Prefs, Style, ThemeFile, Toasts};

pub fn dialog(
    prefs: &Prefs,
    data: &LiveData,
    toasts: &Toasts,
    theme: Option<&ThemeFile>,
) -> adw::PreferencesDialog {
    let dialog = adw::PreferencesDialog::builder().search_enabled(false).build();
    dialog.set_widget_name("preferences");
    dialog.add(&appearance(prefs, theme));
    dialog.add(&sync(data, toasts));
    dialog
}

fn appearance(prefs: &Prefs, theme: Option<&ThemeFile>) -> adw::PreferencesPage {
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

    if let Some(theme) = theme {
        let state = match (theme.is_active(), theme.problems()) {
            (false, _) => "No theme file. The system's colours are used.".to_owned(),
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
            .subtitle("CSS with libadwaita's colour variables, for example made by matugen")
            .title_selectable(true)
            .build();
        group.add(&row);
        page.add(&group);
    }
    page
}

/// "~/.config/…" instead of the whole path.
fn short_path(path: &Path) -> String {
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

fn sync(data: &LiveData, toasts: &Toasts) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title("Sync")
        .icon_name("emblem-synchronizing-symbolic")
        .build();
    let group = adw::PreferencesGroup::builder()
        .title("Spaces")
        .description("Chosen spaces are kept on this computer and work offline.")
        .build();
    let catalog = data.catalog();
    for id in &catalog.spaces {
        let Some(space) = catalog.folders.get(id) else { continue };
        let row = adw::SwitchRow::builder()
            .title(glib::markup_escape_text(&space.title))
            .active(catalog.synced.contains(id))
            .build();
        let (data, toasts, id) = (data.clone(), toasts.clone(), *id);
        row.connect_active_notify(move |row| set_synced(&data, &toasts, id, row.is_active()));
        group.add(&row);
    }
    page.add(&group);
    page
}

fn set_synced(data: &LiveData, toasts: &Toasts, space: FolderId, on: bool) {
    let mut synced = data.catalog().synced.clone();
    synced.retain(|id| *id != space);
    if on {
        synced.push(space);
    }
    let reply = data.backend().set_synced(synced);
    let toasts = toasts.clone();
    glib::spawn_future_local(async move {
        if let Err(error) = reply.await {
            toasts.error(&format!("Could not change what is synced: {error}"));
        }
    });
}
