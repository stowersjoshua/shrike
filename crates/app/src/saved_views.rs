//! Named arrangements of a folder, kept on this computer. They are the same in all its views.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{Backend, FolderId, Scope, ViewSettings};
use serde::{Deserialize, Serialize};
use ui_kit::{LiveData, ViewOptions, chip_button, describe, icon_button, pop_at};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedView {
    name: String,
    settings: ViewSettings,
}

/// The saved views of the folder that is shown.
#[derive(Clone)]
pub struct SavedViews {
    data: LiveData,
    options: ViewOptions,
    /// The chip in the filter bar.
    button: gtk::Button,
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

fn key(folder: FolderId) -> String {
    format!("views/{}", folder.0)
}

async fn load(backend: &dyn Backend, folder: FolderId) -> Result<Vec<SavedView>, String> {
    let text = backend.load_local(key(folder)).await.map_err(|error| error.to_string())?;
    let Some(text) = text else { return Ok(Vec::new()) };
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

async fn store(backend: &dyn Backend, folder: FolderId, views: &[SavedView]) -> Result<(), String> {
    let text = serde_json::to_string(views).map_err(|error| error.to_string())?;
    backend.save_local(key(folder), text).await.map_err(|error| error.to_string())
}

/// Adds a view, or replaces the one with this name.
fn put(views: &mut Vec<SavedView>, view: SavedView) {
    match views.iter_mut().find(|old| old.name == view.name) {
        Some(old) => *old = view,
        None => views.push(view),
    }
}

impl SavedViews {
    pub fn new(data: &LiveData, options: &ViewOptions) -> Self {
        let button = chip_button("Views");
        button.set_widget_name("saved-views");
        button.set_action_name(Some("win.saved-views"));
        button.set_tooltip_text(Some("Saved views"));
        Self { data: data.clone(), options: options.clone(), button, state: Rc::default() }
    }

    pub fn button(&self) -> &gtk::Widget {
        self.button.upcast_ref()
    }

    /// Opens the list below its chip.
    pub fn open(&self) {
        let popover = self.popover();
        popover.connect_closed({
            let button = self.button.clone();
            move |_| {
                let button = button.clone();
                // Later, because GTK first gives the focus back to the chip.
                glib::idle_add_local_once(move || {
                    let focus = button.root().and_then(|root| root.focus());
                    if focus.is_none_or(|focus| focus == button) {
                        button.activate_action("win.focus-view", None).unwrap_or_default();
                    }
                });
            }
        });
        // A narrow window hides the chip, but the command still works.
        let shown =
            Some(self.button.clone().upcast()).filter(|button: &gtk::Widget| button.is_visible());
        if let Some(anchor) = shown.or_else(|| self.button.parent()) {
            pop_at(&popover, &anchor, None);
        }
    }

    pub fn show_scope(&self, scope: Scope) {
        let folder = match scope {
            Scope::Folder(id) => Some(id),
            Scope::MyWork => None,
        };
        self.state.folder.set(folder);
        self.state.views.borrow_mut().clear();
        self.state.loaded.set(false);
        let Some(folder) = folder else { return };
        let this = self.clone();
        glib::spawn_future_local(async move {
            let views = load(this.data.backend().as_ref(), folder).await;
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
            let stored = store(this.data.backend().as_ref(), folder, &views).await;
            if let Err(error) = &stored {
                tracing::error!(error, "could not store the saved views");
            } else if this.state.folder.get() == Some(folder) {
                this.state.views.replace(views);
            }
            done(stored.is_ok());
        });
    }

    /// The list of views, with a field to save the current one.
    fn popover(&self) -> gtk::Popover {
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
        let now = self.options.get();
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
        let mut first = None;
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
            let options = self.options.clone();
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
            first.get_or_insert(open.clone());
            row.append(&open);
            row.append(&remove);
            content.append(&row);
        }
        self.add_entry(content, popover, first);
    }

    fn add_entry(&self, content: &gtk::Box, popover: &gtk::Popover, first: Option<gtk::Button>) {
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
                let view = SavedView { name, settings: this.options.get() };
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
        let start = first.map_or(entry.upcast::<gtk::Widget>(), Cast::upcast);
        if popover.is_visible() {
            start.grab_focus();
        } else {
            popover.connect_show(move |_| {
                start.grab_focus();
            });
        }
    }
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use demo::known::{fields, folders, people};
    use model::{Condition, Property, Sort, Test};

    use super::*;

    /// The demo backend answers at once, so nothing has to wake this up.
    fn now<T>(future: impl Future<Output = T>) -> T {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("not finished"),
        }
    }

    #[test]
    fn cap_saved_views__persist_filter_sorting_group_and_columns() {
        let backend = demo::DemoBackend::new();
        let folder = folders::HARBOR_DRONE;
        assert_eq!(now(load(&backend, folder)), Ok(Vec::new()));

        let mut settings = ViewSettings {
            sort: Sort::By { property: Property::Field(fields::SUBSYSTEM), descending: true },
            group: Some(Property::Assignees),
            columns: vec![(Property::Title, 333), (Property::Due, 77)],
            show_completed: true,
            ..ViewSettings::default()
        };
        let test = Test::AssignedTo(vec![people::RAVI]);
        settings.filter.conditions.push(Condition { negate: true, test });
        let mine = SavedView { name: "Not mine".into(), settings };
        let mut views = Vec::new();
        put(&mut views, SavedView { settings: ViewSettings::default(), ..mine.clone() });
        put(&mut views, SavedView { name: "Plain".into(), ..mine.clone() });
        // The same name again replaces the view, and keeps its place.
        put(&mut views, mine.clone());
        assert_eq!(now(store(&backend, folder, &views)), Ok(()));

        // Another handle knows nothing but what was stored.
        let read = now(load(&backend.clone(), folder)).expect("it is readable");
        assert_eq!(read, views);
        assert_eq!(read[0], mine);
        assert_eq!(now(load(&backend, FolderId(12))), Ok(Vec::new()), "each folder has its own");
    }
}
