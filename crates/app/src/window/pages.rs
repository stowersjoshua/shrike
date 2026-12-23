//! Moving between pages, and what each of them shows around the view.

use super::*;

impl Shell {
    /// Goes to a page and adds it to the history.
    pub(super) fn go(&self, page: Page) {
        self.expected.set(None);
        self.leave();
        self.history.borrow_mut().visit(page);
        self.show(page.into());
        self.focus_view();
        self.remember(page);
    }

    /// The view that was used last for the folder. A new one opens like the folder before it.
    pub(super) fn view_for(&self, folder: FolderId) -> ViewKind {
        let shown = self.shown.get().filter(|kind| ViewKind::FOLDER.contains(kind));
        self.local.last_view(folder).or(shown).unwrap_or(ViewKind::Table)
    }

    pub(super) fn leave(&self) {
        let position = self.shown_view().map(|view| view.position()).unwrap_or_default();
        self.history.borrow_mut().leave(position);
    }

    pub(super) fn step(&self, step: impl FnOnce(&mut History) -> Option<Place>) {
        self.leave();
        let place = step(&mut self.history.borrow_mut());
        if let Some(place) = place {
            self.show(place);
            self.focus_view();
        }
    }

    pub(super) fn remember(&self, page: Page) {
        self.local.update_session(|session| session.page = Some(page));
        if let Page::Folder(id, kind) = page {
            self.local.remember_view(id, kind);
            let catalog = self.context.data.catalog();
            if let Some(folder) = catalog.folders.get(&id) {
                self.local.visited(Visit {
                    item: Item::Folder(id),
                    title: folder.title.clone(),
                    location: places::location(&catalog, id),
                });
            }
        }
    }

    pub(super) fn show(&self, place: Place) {
        // It would hide what was asked for.
        self.fill_with_detail(false);
        let page = place.page;
        let scope_changed = page.scope().is_some() && page.scope() != self.context.data.scope();
        if scope_changed {
            self.context.selection.clear();
        }
        if let Some(old) = self.shown_view()
            && page.view() != self.shown.get()
        {
            old.set_visible(false);
        }
        self.shown.set(page.view());
        if let Some(scope) = page.scope() {
            if scope_changed {
                // Before the scope changes, so these are not yet choices of the user to store.
                self.loading.set(true);
                self.load_options(scope);
                self.loading.set(false);
                self.context.data.set_scope(scope);
                for view in self.views.borrow().values() {
                    view.set_scope(scope);
                }
            }
            if let Some(view) = self.shown_view() {
                view.set_visible(true);
                if place.position != Position::default() {
                    view.restore(place.position);
                }
            }
        }
        self.switching.set(true);
        match page {
            Page::Folder(_, kind) => {
                self.folder_views.set_visible_child_name(kind.id());
                self.pages.set_visible_child_name("folder");
            }
            Page::MyWork => self.pages.set_visible_child_name(ViewKind::MyWork.id()),
            Page::Recent => {
                self.recent.update();
                self.pages.set_visible_child_name("recent");
            }
            Page::Pending => {
                self.pending.update();
                self.pages.set_visible_child_name("pending");
            }
        }
        self.switching.set(false);
        self.sidebar.set_current(page);
        if let Page::Folder(id, _) = page
            && !self.local.is_starred(Item::Folder(id))
        {
            self.sidebar.reveal(id);
        }
        self.show_title();
        self.remember_above();
        self.install_view();
        self.tell_viewing();
    }

    /// Title, switcher and filter bar of the current page.
    pub(super) fn show_title(&self) {
        let Some(page) = self.history.borrow().current() else { return };
        let catalog = self.context.data.catalog();
        let (title, location, starred) = match page {
            Page::MyWork => ("My Work".to_owned(), String::new(), false),
            Page::Recent => ("Recent".to_owned(), String::new(), false),
            Page::Pending => ("Pending edits".to_owned(), String::new(), false),
            Page::Folder(id, _) => (
                catalog.folders.get(&id).map(|f| f.title.clone()).unwrap_or_default(),
                places::location(&catalog, id),
                self.local.is_starred(Item::Folder(id)),
            ),
        };
        self.window.set_title(Some(&format!("{title} – Shrike")));
        self.header.set_place(&title, &location, starred);
        let folder = matches!(page, Page::Folder(..));
        self.header.show_switcher(folder);
        self.bottom_bar.set_visible(folder);
        self.filter_bar.widget().set_visible(page.view().is_some());
    }

    /// The view that is on screen, built if this is its first time.
    pub(super) fn shown_view(&self) -> Option<Rc<dyn View>> {
        self.shown.get().map(|kind| self.view(kind))
    }

    pub(super) fn view(&self, kind: ViewKind) -> Rc<dyn View> {
        if let Some(view) = self.views.borrow().get(&kind) {
            return view.clone();
        }
        let view = views::build(kind, self.context.clone());
        let holder = if kind == ViewKind::MyWork {
            self.pages.child_by_name(kind.id())
        } else {
            self.folder_views.child_by_name(kind.id())
        };
        if let Some(holder) = holder.and_downcast::<adw::Bin>() {
            holder.set_child(Some(&view.widget()));
        }
        if let Some(scope) = self.context.data.scope() {
            view.set_scope(scope);
        }
        self.views.borrow_mut().insert(kind, view.clone());
        view
    }

    /// Puts the current view's controls and commands in place.
    pub(super) fn install_view(&self) {
        match self.shown_view() {
            Some(view) => {
                let settings = view.settings_popover();
                let mut tools = view.toolbar();
                if view.kind() != ViewKind::MyWork {
                    tools.push(self.saved_views.button_for(&view).clone());
                }
                self.filter_bar.set_tools(&tools, settings.as_ref());
                self.registry.install_for(VIEW, view.commands(), &view.widget());
            }
            None => {
                self.filter_bar.set_tools(&[], None);
                self.registry.install_for(VIEW, Vec::new(), self.pages.upcast_ref());
            }
        }
        self.registry.refresh();
    }

    pub(super) fn view_switched(&self) {
        if self.switching.get() {
            return;
        }
        let name = self.folder_views.visible_child_name();
        let kind = name.and_then(|name| ViewKind::from_id(&name));
        if let Some(kind) = kind {
            self.switch_view(kind);
        }
    }

    pub(super) fn switch_view(&self, kind: ViewKind) {
        let page = self.history.borrow().current();
        match (page, kind) {
            (_, ViewKind::MyWork) => self.go(Page::MyWork),
            (Some(Page::Folder(id, _)), kind) => self.go(Page::Folder(id, kind)),
            // From other pages, back to the last folder in that view.
            _ => {
                let visits = self.local.recent(&self.context.data.catalog());
                let folder = visits.iter().find_map(|visit| match visit.item {
                    Item::Folder(id) => Some(id),
                    Item::Task(_) => None,
                });
                match folder {
                    Some(id) => self.go(Page::Folder(id, kind)),
                    None => self.toasts.info("Open a folder first"),
                }
            }
        }
    }

    pub(super) fn load_options(&self, scope: Scope) {
        self.saved_views.show_scope(scope);
        if let Some(known) = self.local.known_settings(scope) {
            self.context.options.set(known);
            return;
        }
        self.context.options.set(ViewSettings::default());
        let (local, options, data) =
            (self.local.clone(), self.context.options.clone(), self.context.data.clone());
        glib::spawn_future_local(async move {
            let saved = local.settings(scope).await;
            // Do not overwrite another scope, or what the user changed in the meantime.
            let untouched = options.get() == ViewSettings::default();
            if let Some(saved) = saved
                && data.scope() == Some(scope)
                && untouched
            {
                options.set(saved);
            }
        });
    }

    pub(super) fn options_changed(&self) {
        let Some(scope) = self.context.data.scope().filter(|_| !self.loading.get()) else { return };
        let options = self.context.options.get();
        let known = self.local.known_settings(scope);
        if known.as_ref() != Some(&options)
            && (known.is_some() || options != ViewSettings::default())
        {
            self.local.save_settings(scope, &options);
        }
    }

    pub(super) fn show_about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name("Shrike")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("Joshua Stowers")
            .website("https://github.com/stowersjoshua/shrike")
            .issue_url("https://github.com/stowersjoshua/shrike/issues")
            .comments("An unofficial client. It is not made or supported by Wrike.")
            .build();
        about.present(Some(&self.window));
    }
}
