//! Named arrangements of a folder's table, kept on this computer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{Backend, FolderId, ViewSettings};
use serde::{Deserialize, Serialize};
use ui_kit::{ViewContext, describe, icon_button};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedView {
    pub name: String,
    pub settings: ViewSettings,
}

/// The saved views of the folder that is shown.
#[derive(Clone)]
pub struct SavedViews {
    cx: ViewContext,
    state: Rc<State>,
}

#[derive(Debug, Default)]
struct State {
    folder: Cell<Option<FolderId>>,
    views: RefCell<Vec<SavedView>>,
    /// Nothing is written before the old list is known, or it would be lost.
    loaded: Cell<bool>,
}

impl std::fmt::Debug for SavedViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SavedViews").field(&self.state).finish()
    }
}

pub fn key(folder: FolderId) -> String {
    format!("views/{}", folder.0)
}

pub async fn load(backend: &dyn Backend, folder: FolderId) -> Result<Vec<SavedView>, String> {
    let text = backend.load_local(key(folder)).await.map_err(|error| error.to_string())?;
    let Some(text) = text else { return Ok(Vec::new()) };
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

pub async fn store(
    backend: &dyn Backend,
    folder: FolderId,
    views: &[SavedView],
) -> Result<(), String> {
    let text = serde_json::to_string(views).map_err(|error| error.to_string())?;
    backend.save_local(key(folder), text).await.map_err(|error| error.to_string())
}

/// Adds a view, or replaces the one with this name.
pub fn put(views: &mut Vec<SavedView>, view: SavedView) {
    match views.iter_mut().find(|old| old.name == view.name) {
        Some(old) => *old = view,
        None => views.push(view),
    }
}

impl SavedViews {
    pub fn new(cx: ViewContext) -> Self {
        Self { cx, state: Rc::default() }
    }

    pub fn set_folder(&self, folder: Option<FolderId>) {
        self.state.folder.set(folder);
        self.state.views.borrow_mut().clear();
        self.state.loaded.set(false);
        let Some(folder) = folder else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let views = load(this.cx.data.backend().as_ref(), folder).await;
            if this.state.folder.get() != Some(folder) {
                return;
            }
            match views {
                Ok(views) => {
                    this.state.views.replace(views);
                    this.state.loaded.set(true);
                }
                Err(error) => tracing::error!(error, "could not read the saved views"),
            }
        });
    }

    /// Stores the list, and shows it only once that worked.
    fn change(&self, change: impl FnOnce(&mut Vec<SavedView>), done: impl Fn(bool) + 'static) {
        let Some(folder) = self.state.folder.get().filter(|_| self.state.loaded.get()) else {
            done(false);
            return;
        };
        let mut views = self.state.views.borrow().clone();
        change(&mut views);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let stored = store(this.cx.data.backend().as_ref(), folder, &views).await;
            if let Err(error) = &stored {
                tracing::error!(error, "could not store the saved views");
            } else if this.state.folder.get() == Some(folder) {
                this.state.views.replace(views);
            }
            done(stored.is_ok());
        });
    }

    /// The list of views, with a field to save the current one.
    pub fn popover(&self) -> gtk::Popover {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .css_classes(["saved-views"])
            .build();
        let popover = gtk::Popover::builder()
            .child(&content)
            .has_arrow(false)
            .css_classes(["picker"])
            .build();
        self.fill(&content, &popover);
        popover
    }

    fn fill(&self, content: &gtk::Box, popover: &gtk::Popover) {
        while let Some(old) = content.first_child() {
            content.remove(&old);
        }
        let now = self.cx.options.get();
        let views = self.state.views.borrow().clone();
        if views.is_empty() {
            let hint = gtk::Label::builder()
                .label("Keep this filter, sorting, grouping and these columns under a name.")
                .wrap(true)
                .max_width_chars(34)
                .xalign(0.0)
                .css_classes(["dimmed", "hint"])
                .build();
            content.append(&hint);
        }
        for view in views {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 2);
            let label = gtk::Label::builder()
                .label(&view.name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let open = gtk::Button::builder().child(&label).css_classes(["flat"]).build();
            open.set_hexpand(true);
            describe::set_label(&open, &view.name);
            if view.settings == now {
                label.add_css_class("heading");
            }
            let options = self.cx.options.clone();
            let weak = popover.downgrade();
            let settings = view.settings.clone();
            open.connect_clicked(move |_| {
                if let Some(popover) = weak.upgrade() {
                    popover.popdown();
                }
                options.set(settings.clone());
            });
            let remove = icon_button("user-trash-symbolic", &format!("Remove “{}”", view.name));
            let this = self.clone();
            let (weak, list) = (popover.downgrade(), content.downgrade());
            let name = view.name.clone();
            remove.connect_clicked(move |_| {
                let (again, weak, list) = (this.clone(), weak.clone(), list.clone());
                let name = name.clone();
                this.change(
                    move |views| views.retain(|view| view.name != name),
                    move |_| {
                        if let (Some(popover), Some(list)) = (weak.upgrade(), list.upgrade()) {
                            again.fill(&list, &popover);
                        }
                    },
                );
            });
            row.append(&open);
            row.append(&remove);
            content.append(&row);
        }
        self.add_entry(content, popover);
    }

    fn add_entry(&self, content: &gtk::Box, popover: &gtk::Popover) {
        let entry = gtk::Entry::builder()
            .placeholder_text("Save as…")
            .hexpand(true)
            .margin_top(4)
            .secondary_icon_name("document-save-symbolic")
            .secondary_icon_tooltip_text("Save")
            .build();
        describe::set_label(&entry, "Name for this view");
        let save = {
            let this = self.clone();
            let popover = popover.downgrade();
            move |entry: &gtk::Entry| {
                let name = entry.text().trim().to_owned();
                if name.is_empty() {
                    entry.add_css_class("error");
                    return;
                }
                let view = SavedView { name, settings: this.cx.options.get() };
                let (entry, popover) = (entry.clone(), popover.clone());
                this.change(
                    move |views| put(views, view),
                    move |stored| match popover.upgrade() {
                        Some(popover) if stored => popover.popdown(),
                        _ => entry.add_css_class("error"),
                    },
                );
            }
        };
        entry.connect_changed(|entry| entry.remove_css_class("error"));
        entry.connect_activate(save.clone());
        entry.connect_icon_release(move |entry, _| save(entry));
        content.append(&entry);
        // Opening a view is more frequent than saving one.
        let list = content.downgrade();
        popover.connect_show(move |_| {
            let first = list.upgrade().and_then(|list| list.first_child());
            if !first.is_some_and(|first| first.child_focus(gtk::DirectionType::TabForward)) {
                entry.grab_focus();
            }
        });
    }
}
