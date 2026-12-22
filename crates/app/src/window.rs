//! The main window: puts the parts together and moves between pages.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use model::{Scope, SyncPhase, Task, TaskId, ViewSettings};
use ui_kit::{
    Command, CommandGroup, Density, DetailView, Draft, Edits, FilterBar, LiveData, Navigate,
    Notice, Position, Prefs, Selection, ThemeFile, Toasts, View, ViewContext, ViewKind,
    ViewOptions, icon_button, places, pop_at,
};

use crate::commands::{DETAIL, Registry, TASK, VIEW};
use crate::header::Header;
use crate::history::{History, Page, Place};
use crate::local::{Item, Local, Visit};
use crate::pages::{PendingPage, RecentPage};
use crate::palette::{CommandPalette, Mode};
use crate::sidebar::{Action, Sidebar, Target};
use crate::task_edits::{self, Field};
use crate::{preferences, views};

/// Below these widths, in units that grow with the text size, panes start to overlap.
/// They avoid a third, half and two thirds of common screens, which tiling compositors use.
const DETAIL_OVERLAPS: f64 = 1199.0;
const SIDEBAR_OVERLAPS: f64 = 859.0;
const ONE_PANE: f64 = 599.0;

/// The main window. Clones refer to the same one.
#[derive(Clone, Debug)]
pub struct Window {
    shell: Rc<Shell>,
}

struct Shell {
    /// To hand out to closures that must not keep the window alive.
    this: Weak<Shell>,
    window: adw::ApplicationWindow,
    context: ViewContext,
    local: Local,
    toasts: Toasts,
    theme: Option<ThemeFile>,
    registry: Registry,
    history: RefCell<History>,
    views: RefCell<HashMap<ViewKind, Rc<dyn View>>>,
    shown: Cell<Option<ViewKind>>,
    detail: Rc<dyn DetailView>,
    detail_title: gtk::Label,
    open_task: Cell<Option<TaskId>>,
    header: Header,
    filter_bar: FilterBar,
    sidebar: Sidebar,
    palette: CommandPalette,
    notice: Notice,
    recent: RecentPage,
    pending: PendingPage,
    pages: gtk::Stack,
    folder_views: adw::ViewStack,
    bottom_bar: adw::ViewSwitcherBar,
    /// Sidebar and the rest.
    outer: adw::OverlaySplitView,
    /// Content and detail pane.
    inner: adw::OverlaySplitView,
    menu: gtk::MenuButton,
    my_work: Cell<usize>,
    /// Set while the code, not the user, changes the view switcher.
    switching: Cell<bool>,
}

impl std::fmt::Debug for Shell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell").field("history", &self.history).finish_non_exhaustive()
    }
}

/// Lets views open things without knowing the window.
struct Navigator(RefCell<Weak<Shell>>);

impl Navigator {
    fn shell(&self) -> Option<Rc<Shell>> {
        self.0.borrow().upgrade()
    }
}

impl Navigate for Navigator {
    fn open_task(&self, task: TaskId) {
        if let Some(shell) = self.shell() {
            shell.show_task(task, true);
        }
    }

    fn open_scope(&self, scope: Scope, view: Option<ViewKind>) {
        let Some(shell) = self.shell() else { return };
        shell.go(match scope {
            Scope::MyWork => Page::MyWork,
            Scope::Folder(id) => {
                let known = view.filter(|kind| ViewKind::FOLDER.contains(kind));
                Page::Folder(id, known.unwrap_or_else(|| shell.local.last_view(id)))
            }
        });
    }

    fn new_task(&self, draft: Draft) {
        if let Some(shell) = self.shell() {
            shell.new_task(draft);
        }
    }
}

impl Window {
    /// Builds the window without showing it. `local` must be loaded.
    pub fn new(
        app: &adw::Application,
        data: LiveData,
        local: Local,
        prefs: Prefs,
        theme: Option<ThemeFile>,
    ) -> Self {
        let session = local.session();
        let (width, height) = session.size.unwrap_or((1440, 900));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Wrike Client")
            .default_width(width)
            .default_height(height)
            .maximized(session.maximized)
            .width_request(360)
            .height_request(294)
            .build();
        // Not through the builder, which would drop the class that sets the text color.
        window.add_css_class("main");
        let overlay = adw::ToastOverlay::new();
        let toasts = Toasts::new(&overlay);
        let navigator = Rc::new(Navigator(RefCell::new(Weak::new())));
        let context = ViewContext {
            data: data.clone(),
            selection: Selection::new(),
            edits: Edits::new(data.backend().clone(), toasts.clone()),
            options: ViewOptions::default(),
            prefs,
            navigate: navigator.clone(),
        };
        let registry = Registry::new(app, &window);
        let folder_views =
            adw::ViewStack::builder().enable_transitions(false).vexpand(true).build();
        let shell = Rc::new_cyclic(|this| Shell {
            this: this.clone(),
            window,
            local: local.clone(),
            theme,
            history: RefCell::default(),
            views: RefCell::default(),
            shown: Cell::new(None),
            detail: views::detail(context.clone()),
            detail_title: gtk::Label::builder()
                .css_classes(["dimmed"])
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .xalign(0.0)
                .build(),
            open_task: Cell::new(None),
            header: Header::new(&folder_views, data.clock()),
            filter_bar: FilterBar::new(&context.options, &data),
            sidebar: Sidebar::new(data.catalog()),
            palette: CommandPalette::new(&data, &local, &registry),
            notice: Notice::new(),
            recent: RecentPage::new(&local),
            pending: PendingPage::new(&data, &toasts),
            pages: gtk::Stack::builder().vexpand(true).build(),
            bottom_bar: adw::ViewSwitcherBar::builder().stack(&folder_views).build(),
            folder_views,
            outer: adw::OverlaySplitView::builder()
                .min_sidebar_width(236.0)
                .max_sidebar_width(236.0)
                .build(),
            inner: adw::OverlaySplitView::builder()
                .sidebar_position(gtk::PackType::End)
                .min_sidebar_width(340.0)
                .max_sidebar_width(372.0)
                .sidebar_width_fraction(0.36)
                .pin_sidebar(true)
                .show_sidebar(false)
                .enable_show_gesture(false)
                .build(),
            menu: gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .tooltip_text("Menu")
                .primary(false)
                .css_classes(["flat"])
                .build(),
            my_work: Cell::new(0),
            switching: Cell::new(false),
            toasts,
            registry,
            context,
        });
        navigator.0.replace(Rc::downgrade(&shell));
        shell.build(&overlay);
        shell.registry.install(shell.commands());
        let pages = shell.pages.clone();
        shell.registry.install_for(TASK, shell.task_commands(), pages.upcast_ref());
        shell.menu.set_menu_model(Some(&shell.registry.menu(&[
            &["new-task", "sync-now"],
            &["undo", "redo"],
            &["toggle-sidebar", "preferences", "shortcuts", "about"],
        ])));
        shell.connect();
        shell.apply_preferences();
        shell.outer.set_show_sidebar(!session.sidebar_hidden);
        shell.sidebar.expand(&session.expanded);
        // The window owns the shell; everything else refers to it weakly.
        let owner = RefCell::new(Some(shell.clone()));
        shell.window.connect_destroy(move |_| drop(owner.take()));
        Self { shell }
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.shell.window
    }

    pub fn context(&self) -> &ViewContext {
        &self.shell.context
    }

    /// Goes to the page that was open last, or to My Work.
    pub fn restore(&self) {
        let catalog = self.shell.context.data.catalog();
        let page = self.shell.local.session().page.filter(|page| match page {
            Page::Folder(id, _) => catalog.folders.contains_key(id),
            _ => true,
        });
        self.shell.go(page.unwrap_or(Page::MyWork));
    }

    /// Makes the keys of the view work without a click.
    pub fn focus_view(&self) {
        self.shell.focus_view();
    }

    pub fn go(&self, page: Page) {
        self.shell.go(page);
    }

    pub fn show_task(&self, task: TaskId) {
        self.shell.context.selection.select_only(task);
        self.shell.show_task(task, false);
    }

    pub fn show_palette(&self, mode: Mode) {
        self.shell.palette.show(mode);
    }
}

impl Shell {
    fn build(&self, overlay: &adw::ToastOverlay) {
        self.sidebar.widget().set_vexpand(true);
        self.outer.set_sidebar(Some(&self.build_sidebar()));

        for kind in ViewKind::FOLDER {
            // An empty holder; the view itself is built when it is first opened.
            let holder = adw::Bin::new();
            self.folder_views.add_titled_with_icon(
                &holder,
                Some(kind.id()),
                kind.title(),
                kind.icon(),
            );
        }
        self.pages.add_named(&self.folder_views, Some("folder"));
        self.pages.add_named(&adw::Bin::new(), Some(ViewKind::MyWork.id()));
        self.pages.add_named(self.recent.widget(), Some("recent"));
        self.pages.add_named(self.pending.widget(), Some("pending"));
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.append(self.notice.widget());
        body.append(self.filter_bar.widget());
        body.append(&self.pages);
        let content = adw::ToolbarView::builder()
            .content(&body)
            .top_bar_style(adw::ToolbarStyle::RaisedBorder)
            .build();
        content.add_top_bar(&self.header.bar);
        content.add_bottom_bar(&self.bottom_bar);
        // The header adapts to its own width, which also depends on the panes that are open.
        let content = adw::BreakpointBin::builder()
            .child(&content)
            .width_request(320)
            .height_request(200)
            .build();
        self.header_breakpoints(&content);
        overlay.set_child(Some(&content));

        self.inner.set_content(Some(overlay));
        self.inner.set_sidebar(Some(&self.build_detail()));
        self.outer.set_content(Some(&self.inner));
        let root = gtk::Overlay::builder().child(&self.outer).build();
        root.add_overlay(self.palette.widget());
        self.window.set_content(Some(&root));
        self.window_breakpoints();
    }

    fn build_sidebar(&self) -> gtk::Widget {
        self.menu.set_widget_name("menu");
        ui_kit::describe::set_label(&self.menu, "Menu");
        let search = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        search.append(&gtk::Label::builder().label("Search").css_classes(["dimmed"]).build());
        search.append(ui_kit::KeyHint::new("<Control>k").widget());
        let search = gtk::Button::builder()
            .child(&search)
            .action_name("win.palette")
            .css_classes(["flat", "search"])
            .build();
        search.set_widget_name("search");
        ui_kit::describe::set_label(&search, "Search");
        let bar = adw::HeaderBar::builder().show_title(false).build();
        bar.add_css_class("main");
        bar.pack_start(&self.menu);
        bar.pack_end(&search);
        let page = adw::ToolbarView::builder().content(self.sidebar.widget()).build();
        page.add_top_bar(&bar);
        page.set_widget_name("sidebar");
        page.upcast()
    }

    fn build_detail(&self) -> gtk::Widget {
        let close = icon_button("pane-end-symbolic", "Hide the detail pane");
        close.set_action_name(Some("win.toggle-detail"));
        close.set_widget_name("close-detail");
        let open = icon_button("adw-external-link-symbolic", "Open in Wrike");
        open.set_action_name(Some("win.open-in-wrike"));
        let bar =
            adw::HeaderBar::builder().show_title(false).show_start_title_buttons(false).build();
        bar.add_css_class("main");
        bar.pack_start(&self.detail_title);
        bar.pack_end(&close);
        bar.pack_end(&open);
        let page = adw::ToolbarView::builder()
            .content(&self.detail.widget())
            .top_bar_style(adw::ToolbarStyle::RaisedBorder)
            .css_classes(["detail-pane"])
            .build();
        page.add_top_bar(&bar);
        page.set_widget_name("detail");
        page.upcast()
    }

    fn window_breakpoints(&self) {
        for width in [DETAIL_OVERLAPS, SIDEBAR_OVERLAPS, ONE_PANE] {
            let breakpoint = max_width(width);
            breakpoint.add_setter(&self.inner, "collapsed", Some(&true.to_value()));
            if width <= SIDEBAR_OVERLAPS {
                breakpoint.add_setter(&self.outer, "collapsed", Some(&true.to_value()));
            }
            if width <= ONE_PANE {
                let all = 10_000.0_f64.to_value();
                breakpoint.add_setter(&self.inner, "max-sidebar-width", Some(&all));
                let whole = 1.0_f64.to_value();
                breakpoint.add_setter(&self.inner, "sidebar-width-fraction", Some(&whole));
            }
            self.window.add_breakpoint(breakpoint);
        }
    }

    fn header_breakpoints(&self, bin: &adw::BreakpointBin) {
        let hide = |breakpoint: &adw::Breakpoint, widgets: &[&gtk::Widget]| {
            for widget in widgets {
                breakpoint.add_setter(*widget, "visible", Some(&false.to_value()));
            }
        };
        let location = self.header.location.upcast_ref::<gtk::Widget>();
        let sync = self.header.sync_text.upcast_ref::<gtk::Widget>();
        let new = self.header.new_text.upcast_ref::<gtk::Widget>();
        let medium = max_width(810.0);
        hide(&medium, &[location, sync]);
        let small = max_width(700.0);
        hide(&small, &[location, sync, new]);
        let narrow = max_width(560.0);
        hide(&narrow, &[location, sync, new, self.header.switcher.upcast_ref()]);
        narrow.add_setter(&self.bottom_bar, "reveal", Some(&true.to_value()));
        for breakpoint in [medium, small, narrow] {
            bin.add_breakpoint(breakpoint);
        }
    }

    /// A callback on the shell that does nothing after the window is gone.
    fn call(&self, f: impl Fn(&Rc<Self>) + Clone + 'static) -> impl Fn() + Clone + 'static {
        let weak = self.this.clone();
        move || {
            if let Some(this) = weak.upgrade() {
                f(&this);
            }
        }
    }

    fn connect(&self) {
        let data = &self.context.data;
        let window = &self.window;
        self.context.prefs.on_change(self.call(|s| s.preferences_changed())).tie(window);
        self.local.on_change(self.call(|s| s.update_sidebar())).tie(window);
        self.context.selection.on_change(self.call(|s| s.selection_changed())).tie(window);
        self.context.edits.on_change(self.call(|s| s.registry.refresh())).tie(window);
        self.context.options.on_change(self.call(|s| s.options_changed())).tie(window);
        data.on_catalog(self.call(|s| s.catalog_changed())).tie(window);
        data.on_sync(self.call(|s| s.sync_changed())).tie(window);
        data.on_any_task({
            let count = self.call(|s| s.count_my_work());
            move |_| count()
        })
        .tie(window);
        data.on_tasks({
            let refresh = self.call(|s| {
                let data = s.context.data.clone();
                s.context
                    .selection
                    .retain(|id| data.load() != ui_kit::Load::Ready || data.task(id).is_some());
                s.registry.refresh();
            });
            move |_| refresh()
        })
        .tie(window);

        let weak = self.this.clone();
        self.sidebar
            .on_open(move |target| {
                let Some(shell) = weak.upgrade() else { return };
                if shell.outer.is_collapsed() {
                    shell.outer.set_show_sidebar(false);
                }
                match target {
                    Target::Page(page) => shell.go(page),
                    Target::Item(item) => shell.open(item),
                }
            })
            .tie(window);
        let weak = self.this.clone();
        self.sidebar
            .on_action(move |item, action| {
                let Some(shell) = weak.upgrade() else { return };
                match action {
                    Action::Star => shell.toggle_star(item),
                    Action::OpenInWrike => shell.with_permalink(Some(item), Self::open_link),
                    Action::CopyLink => shell.with_permalink(Some(item), Self::copy_link),
                }
            })
            .tie(window);
        let open = |weak: Weak<Self>| {
            move |item| {
                if let Some(shell) = weak.upgrade() {
                    shell.open(item);
                }
            }
        };
        self.palette.on_open(open(self.this.clone())).tie(window);
        self.recent.on_open(open(self.this.clone())).tie(window);
        self.pending.on_open(open(self.this.clone())).tie(window);

        let switched = self.call(|s| s.view_switched());
        self.folder_views.connect_visible_child_notify(move |_| switched());
        let closed = self.call(|s| {
            if !s.inner.shows_sidebar() && s.open_task.take().is_some() {
                s.detail.set_task(None);
                s.tell_viewing();
                s.registry.refresh();
            }
        });
        self.inner.connect_show_sidebar_notify(move |_| closed());
        let hidden = self.call(|s| {
            if !s.outer.is_collapsed() {
                let hidden = !s.outer.shows_sidebar();
                s.local.update_session(|session| session.sidebar_hidden = hidden);
            }
        });
        self.outer.connect_show_sidebar_notify(move |_| hidden());
        for property in ["collapsed", "show-sidebar"] {
            let button = self.header.sidebar.clone();
            button.set_visible(self.outer.is_collapsed());
            self.outer.connect_notify_local(Some(property), move |outer, _| {
                button.set_visible(outer.is_collapsed() || !outer.shows_sidebar());
            });
        }

        let weak = self.this.clone();
        self.window.connect_close_request(move |window| {
            if let Some(shell) = weak.upgrade() {
                shell.local.update_session(|session| {
                    session.maximized = window.is_maximized();
                    session.size = Some(window.default_size());
                    session.expanded = shell.sidebar.expanded();
                });
                shell.local.save_session();
            }
            glib::Propagation::Proceed
        });
        if !data.clock().is_fixed() {
            // "Synced 8 s ago" has to move on by itself, but only while someone can see it.
            let tick = self.call(|s| {
                if s.window.is_active() {
                    s.header.set_sync(&s.context.data.sync(), s.context.data.attention());
                }
            });
            let alive = self.this.clone();
            glib::timeout_add_local(Duration::from_secs(5), move || {
                tick();
                if alive.strong_count() > 0 {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            });
        }
        self.detail_commands();
        self.update_sidebar();
        self.sync_changed();
        self.count_my_work();
    }

    // Pages

    /// Goes to a page and adds it to the history.
    fn go(&self, page: Page) {
        self.leave();
        self.history.borrow_mut().visit(page);
        self.show(page.into());
        self.remember(page);
    }

    fn leave(&self) {
        let position = self.shown_view().map(|view| view.position()).unwrap_or_default();
        self.history.borrow_mut().leave(position);
    }

    fn step(&self, step: impl FnOnce(&mut History) -> Option<Place>) {
        self.leave();
        let place = step(&mut self.history.borrow_mut());
        if let Some(place) = place {
            self.show(place);
        }
    }

    fn remember(&self, page: Page) {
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

    fn show(&self, place: Place) {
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
                self.load_options(scope);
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
        self.install_view();
        self.tell_viewing();
    }

    /// Title, switcher and filter bar of the current page.
    fn show_title(&self) {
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
        self.window.set_title(Some(&format!("{title} – Wrike Client")));
        self.header.set_place(&title, &location, starred);
        let folder = matches!(page, Page::Folder(..));
        self.header.show_switcher(folder);
        self.bottom_bar.set_visible(folder);
        self.filter_bar.widget().set_visible(page.view().is_some());
    }

    /// The view that is on screen, built if this is its first time.
    fn shown_view(&self) -> Option<Rc<dyn View>> {
        self.shown.get().map(|kind| self.view(kind))
    }

    fn view(&self, kind: ViewKind) -> Rc<dyn View> {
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
    fn install_view(&self) {
        match self.shown_view() {
            Some(view) => {
                let settings = view.settings_popover();
                self.filter_bar.set_tools(&view.toolbar(), settings.as_ref());
                self.registry.install_for(VIEW, view.commands(), &view.widget());
            }
            None => {
                self.filter_bar.set_tools(&[], None);
                self.registry.install_for(VIEW, Vec::new(), self.pages.upcast_ref());
            }
        }
        self.registry.refresh();
    }

    fn view_switched(&self) {
        if self.switching.get() {
            return;
        }
        let name = self.folder_views.visible_child_name();
        let kind = name.and_then(|name| ViewKind::from_id(&name));
        if let Some(kind) = kind {
            self.switch_view(kind);
        }
    }

    fn switch_view(&self, kind: ViewKind) {
        let page = self.history.borrow().current();
        match (page, kind) {
            (_, ViewKind::MyWork) => self.go(Page::MyWork),
            (Some(Page::Folder(id, _)), kind) => self.go(Page::Folder(id, kind)),
            // From other pages, back to the last folder in that view.
            _ => {
                let visits = self.local.recent();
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

    fn load_options(&self, scope: Scope) {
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

    fn options_changed(&self) {
        let Some(scope) = self.context.data.scope() else { return };
        let options = self.context.options.get();
        let known = self.local.known_settings(scope);
        if known.as_ref() != Some(&options)
            && (known.is_some() || options != ViewSettings::default())
        {
            self.local.save_settings(scope, &options);
        }
    }

    // Tasks

    fn open(&self, item: Item) {
        match item {
            Item::Folder(id) if self.context.data.catalog().folders.contains_key(&id) => {
                self.go(Page::Folder(id, self.local.last_view(id)));
                self.focus_view();
            }
            Item::Folder(_) => self.toasts.info("This folder no longer exists"),
            Item::Task(id) => {
                self.context.selection.select_only(id);
                self.show_task(id, true);
            }
        }
    }

    fn show_task(&self, task: TaskId, focus: bool) {
        self.open_task.set(Some(task));
        self.detail.set_task(Some(task));
        self.inner.set_show_sidebar(true);
        if focus && self.inner.is_collapsed() {
            self.detail.focus();
        }
        self.tell_viewing();
        self.registry.refresh();
        let this = self.this.clone();
        let reply = self.context.data.backend().detail(task);
        glib::spawn_future_local(async move {
            let (Ok(detail), Some(this)) = (reply.await, this.upgrade()) else { return };
            let catalog = this.context.data.catalog();
            // A subtask is located through its parents.
            let folder = detail
                .task
                .folders
                .first()
                .or_else(|| detail.parents.iter().find_map(|parent| parent.folders.first()));
            let folder = folder.and_then(|id| catalog.folders.get(id));
            let place = folder.map(|folder| folder.title.clone());
            let above = detail.parents.first().map(|parent| parent.title.clone());
            let location: Vec<_> = place.into_iter().chain(above).collect();
            let location = location.join(" / ");
            if this.open_task.get() == Some(task) {
                this.detail_title.set_text(&location);
            }
            let title = detail.task.title;
            this.local.visited(Visit { item: Item::Task(task), title, location });
        });
    }

    fn selection_changed(&self) {
        // While the pane is open it follows the cursor.
        if let (Some(open), Some(cursor)) = (self.open_task.get(), self.context.selection.cursor())
            && open != cursor
        {
            self.show_task(cursor, false);
        }
        self.registry.refresh();
    }

    fn toggle_detail(&self) {
        if self.inner.shows_sidebar() {
            self.inner.set_show_sidebar(false);
            self.focus_view();
        } else if let Some(task) = self.context.selection.cursor() {
            self.show_task(task, true);
        }
    }

    fn new_task(&self, mut draft: Draft) {
        if draft.folder.is_none() && draft.parent.is_none() {
            draft.folder = match self.history.borrow().current() {
                Some(Page::Folder(id, _)) => Some(id),
                _ => None,
            };
        }
        if matches!(self.history.borrow().current(), Some(Page::MyWork)) {
            // A task made in My Work should show up there.
            draft
                .assignees
                .extend(self.context.data.catalog().me.filter(|_| draft.assignees.is_empty()));
        }
        let selection = self.context.selection.clone();
        let (data, edits) = (&self.context.data, &self.context.edits);
        views::new_task(&self.window, data, edits, draft, move |id| selection.select_only(id));
    }

    /// The tasks that a key changes: the selected ones, or else the one under the cursor.
    fn subjects(&self) -> Vec<Task> {
        if self.shown.get().is_none() {
            return Vec::new();
        }
        let selection = &self.context.selection;
        let mut ids = selection.ids();
        if ids.is_empty() {
            ids.extend(selection.cursor());
        }
        ids.into_iter().filter_map(|id| self.context.data.task(id)).collect()
    }

    /// Opens a picker next to the task that the cursor is on.
    fn edit_tasks(&self, field: Field) {
        let (tasks, Some(view)) = (self.subjects(), self.shown_view()) else { return };
        let Some(first) = tasks.first().map(|task| task.id) else { return };
        let near = self.context.selection.cursor().unwrap_or(first);
        let picker = task_edits::picker(field, tasks, &self.context, &self.toasts);
        let closed = self.call(|s| {
            if s.window.visible_dialog().is_none() {
                s.focus_view();
            }
        });
        // The rectangle is taken now, and the picker hangs on the pages: a row can be rebuilt or
        // reused while its picker is open.
        let at = view.anchor(near, field.property()).and_then(|(widget, at)| {
            let corner = gtk::graphene::Point::new(at.x() as f32, at.y() as f32);
            let corner = widget.compute_point(&self.pages, &corner)?;
            let (x, y) = (corner.x() as i32, corner.y() as i32);
            let visible = x < self.pages.width()
                && y < self.pages.height()
                && x + at.width() > 0
                && y + at.height() > 0;
            visible.then(|| gtk::gdk::Rectangle::new(x, y, at.width(), at.height()))
        });
        // Not on screen: where the palette opens, so that the eyes know where to look.
        let at = at.unwrap_or_else(|| {
            gtk::gdk::Rectangle::new(((self.pages.width() - 300) / 2).max(0), 48, 1, 1)
        });
        pop_at(&picker, &self.pages, Some(at));
        // After `pop_at` has let go of the picker, which it also does when idle.
        picker.connect_closed(move |_| {
            glib::idle_add_local_once({
                let closed = closed.clone();
                move || closed()
            });
        });
    }

    fn task_commands(&self) -> Vec<Command> {
        let command = |id, title: &str, field, keys: &[&'static str], also| {
            let weak = self.this.clone();
            Command::new(id, title, CommandGroup::Tasks, self.call(move |s| s.edit_tasks(field)))
                .keys(keys)
                .also(also)
                .when(move || weak.upgrade().is_some_and(|s| !s.subjects().is_empty()))
        };
        vec![
            command(
                "set-status",
                "Set the status",
                Field::Status,
                &["s"],
                "workflow done complete",
            ),
            command("set-assignees", "Assign people", Field::Assignees, &["a"], "assignee owner"),
            command("set-due", "Set the due date", Field::Due, &["d"], "deadline schedule end"),
            command("set-start", "Set the start date", Field::Start, &[], "schedule begin"),
            command("set-importance", "Set the importance", Field::Importance, &["p"], "priority"),
            command("set-folders", "Change the location", Field::Folders, &["l"], "move folder"),
        ]
    }

    /// The task whose page or link a command is about.
    fn subject(&self) -> Option<TaskId> {
        self.context.selection.cursor().or(self.open_task.get())
    }

    /// What "Open in Wrike" and "Copy link" are about: the task, or else the folder.
    fn linked_item(&self) -> Option<Item> {
        self.subject().map(Item::Task).or_else(|| match self.history.borrow().current() {
            Some(Page::Folder(id, _)) => Some(Item::Folder(id)),
            _ => None,
        })
    }

    fn with_permalink(&self, item: Option<Item>, f: impl Fn(&Self, &str) + 'static) {
        let Some(this) = self.this.upgrade() else { return };
        glib::spawn_future_local(async move {
            let data = &this.context.data;
            let link = match item {
                Some(Item::Task(task)) => {
                    data.backend().detail(task).await.ok().and_then(|detail| detail.task.permalink)
                }
                Some(Item::Folder(id)) => {
                    data.catalog().folders.get(&id).and_then(|folder| folder.permalink.clone())
                }
                None => None,
            };
            match link {
                Some(link) => f(&this, &link),
                None => this.toasts.info("Wrike has no page for this yet"),
            }
        });
    }

    fn open_link(&self, link: &str) {
        let toasts = self.toasts.clone();
        gtk::UriLauncher::new(link).launch(
            Some(&self.window),
            gio::Cancellable::NONE,
            move |result| {
                if result.is_err() {
                    toasts.error("Could not open the web browser");
                }
            },
        );
    }

    fn copy_link(&self, link: &str) {
        self.window.clipboard().set_text(link);
        self.toasts.info("Link copied");
    }

    fn toggle_star(&self, item: Item) {
        let starred = self.local.toggle_star(item);
        self.show_title();
        if let Some(page) = self.history.borrow().current() {
            self.sidebar.set_current(page);
        }
        self.toasts.info(if starred { "Starred on this computer" } else { "No longer starred" });
    }

    fn tell_viewing(&self) {
        let backend = self.context.data.backend();
        backend.set_viewing(self.shown.get().and(self.context.data.scope()), self.open_task.get());
    }

    // State around the content

    fn catalog_changed(&self) {
        self.sidebar.set_catalog(self.context.data.catalog());
        self.update_sidebar();
        self.show_title();
    }

    fn update_sidebar(&self) {
        let catalog = self.context.data.catalog();
        let recent = self.local.recent();
        let stars = self
            .local
            .stars()
            .into_iter()
            .filter_map(|item| {
                let title = match item {
                    Item::Folder(id) => catalog.folders.get(&id).map(|f| f.title.clone()),
                    Item::Task(_) => None,
                };
                let known = recent.iter().find(|visit| visit.item == item);
                title.or_else(|| known.map(|visit| visit.title.clone())).map(|title| (item, title))
            })
            .collect();
        let data = &self.context.data;
        self.sidebar.update(stars, self.my_work.get(), data.sync().pending + data.attention());
    }

    fn sync_changed(&self) {
        let data = &self.context.data;
        let status = data.sync();
        self.header.set_sync(&status, data.attention());
        match &status.phase {
            SyncPhase::Offline => self
                .notice
                .show("You are offline. Everything you change is kept and sent later.", None),
            SyncPhase::NeedsSignIn => self.notice.show(
                "Wrike no longer accepts the access token. Your edits are kept.",
                Some(("Preferences", "win.preferences")),
            ),
            SyncPhase::Failed { message } => self
                .notice
                .show(&format!("Sync failed: {message}"), Some(("Try again", "win.sync-now"))),
            SyncPhase::Idle | SyncPhase::Syncing { .. } | SyncPhase::Throttled => {
                self.notice.hide();
            }
        }
        if self.history.borrow().current() == Some(Page::Pending) {
            self.pending.update();
        }
        self.update_sidebar();
    }

    fn count_my_work(&self) {
        let reply = self.context.data.backend().tasks(Scope::MyWork);
        let this = self.this.clone();
        glib::spawn_future_local(async move {
            if let (Ok(set), Some(this)) = (reply.await, this.upgrade())
                && this.my_work.replace(set.tasks.len()) != set.tasks.len()
            {
                this.update_sidebar();
            }
        });
    }

    fn preferences_changed(&self) {
        self.apply_preferences();
        self.local.save_preferences(&self.context.prefs.get());
    }

    fn apply_preferences(&self) {
        let prefs = self.context.prefs.get();
        crate::apply_style(prefs.style);
        for density in [Density::Compact, Density::Comfortable] {
            if density == prefs.density {
                self.window.add_css_class(density.css_class());
            } else {
                self.window.remove_css_class(density.css_class());
            }
        }
    }

    fn focus_view(&self) {
        match self.shown_view() {
            Some(view) => view.focus(),
            None => {
                self.pages.child_focus(gtk::DirectionType::TabForward);
            }
        }
    }

    /// Sidebar, content, detail pane, and around again.
    fn focus_next_pane(&self) {
        let focus = gtk::prelude::RootExt::focus(&self.window);
        let inside = |pane: Option<gtk::Widget>| {
            pane.is_some_and(|pane| focus.as_ref().is_some_and(|focus| focus.is_ancestor(&pane)))
        };
        if inside(self.outer.sidebar()) {
            self.focus_view();
        } else if inside(self.inner.sidebar()) || !self.inner.shows_sidebar() {
            if self.outer.shows_sidebar() {
                self.sidebar.focus();
            } else {
                self.focus_view();
            }
        } else {
            self.detail.focus();
        }
    }

    fn show_shortcuts(&self) {
        // Views that were not opened yet are built now, so that their keys are listed.
        let all = ViewKind::FOLDER.into_iter().chain([ViewKind::MyWork]);
        let more = all.flat_map(|kind| self.view(kind).commands()).collect();
        self.registry.shortcuts(more).present(Some(&self.window));
    }

    fn show_about(&self) {
        let about = adw::AboutDialog::builder()
            .application_name("Wrike Client")
            .application_icon(crate::APP_ID)
            .version(env!("CARGO_PKG_VERSION"))
            .developer_name("Joshua Stowers")
            .website("https://github.com/stowersjoshua/wrike-client")
            .issue_url("https://github.com/stowersjoshua/wrike-client/issues")
            .comments("An unofficial client. It is not made or supported by Wrike.")
            .build();
        about.present(Some(&self.window));
    }

    /// Ctrl+Z in a text field undoes typing, everywhere else it undoes the last edit.
    fn undo_or(&self, text_action: &str, otherwise: fn(&Edits)) {
        let focus = gtk::prelude::RootExt::focus(&self.window);
        let text = focus.filter(|focus| focus.is::<gtk::Text>() || focus.is::<gtk::TextView>());
        match text {
            Some(text) => text.activate_action(text_action, None).unwrap_or_default(),
            None => otherwise(&self.context.edits),
        }
    }

    fn detail_commands(&self) {
        self.registry.install_for(DETAIL, self.detail.commands(), &self.detail.widget());
    }

    fn commands(&self) -> Vec<Command> {
        use CommandGroup::{General, Navigation, Tasks, View as ViewGroup};
        let has_task = || {
            let weak = self.this.clone();
            move || weak.upgrade().is_some_and(|s| s.subject().is_some())
        };
        let on_folder = || {
            let weak = self.this.clone();
            move || {
                let page = weak.upgrade().and_then(|s| s.history.borrow().current());
                matches!(page, Some(Page::Folder(..)))
            }
        };
        let has_page = |f: fn(&Shell) -> bool| {
            let weak = self.this.clone();
            move || weak.upgrade().is_some_and(|s| f(&s))
        };
        let folder_of = |s: &Shell| match s.history.borrow().current() {
            Some(Page::Folder(id, _)) => Some(id),
            _ => None,
        };
        let mut all = vec![
            Command::new(
                "palette",
                "Go to or do anything",
                General,
                self.call(|s| {
                    s.palette.show(Mode::Everything);
                }),
            )
            .keys(&["<Control>k"]),
            Command::new(
                "search-everything",
                "Search descriptions and comments",
                General,
                self.call(|s| s.palette.show(Mode::FullText)),
            )
            .keys(&["<Shift><Control>f"]),
            Command::new(
                "undo",
                "Undo",
                General,
                self.call(|s| s.undo_or("text.undo", Edits::undo)),
            )
            .keys(&["<Control>z"]),
            Command::new(
                "redo",
                "Redo",
                General,
                self.call(|s| s.undo_or("text.redo", Edits::redo)),
            )
            .keys(&["<Shift><Control>z"]),
            Command::new(
                "sync-now",
                "Sync now",
                General,
                self.call(|s| {
                    s.context.data.backend().sync_now();
                }),
            )
            .keys(&["<Control>r"])
            .also("refresh reload update"),
            Command::new(
                "preferences",
                "Preferences",
                General,
                self.call(|s| {
                    let (prefs, data) = (&s.context.prefs, &s.context.data);
                    let dialog = preferences::dialog(prefs, data, &s.toasts, s.theme.as_ref());
                    dialog.present(Some(&s.window));
                }),
            )
            .keys(&["<Control>comma"])
            .also("settings theme dark light density"),
            Command::new(
                "shortcuts",
                "Keyboard shortcuts",
                General,
                self.call(|s| s.show_shortcuts()),
            )
            .keys(&["<Control>question"]),
            Command::new(
                "menu",
                "Open the menu",
                General,
                self.call(|s| {
                    if !s.outer.shows_sidebar() {
                        s.outer.set_show_sidebar(true);
                    }
                    s.menu.popup();
                }),
            )
            .keys(&["F10"]),
            Command::new("about", "About Wrike Client", General, self.call(|s| s.show_about())),
            Command::new("quit", "Quit", General, self.call(|s| s.window.close()))
                .keys(&["<Control>q", "<Control>w"]),
            Command::new(
                "recent",
                "Recent items",
                Navigation,
                self.call(|s| {
                    s.palette.show(Mode::Recent);
                }),
            )
            .keys(&["<Control>e"]),
            Command::new("back", "Back", Navigation, self.call(|s| s.step(History::back)))
                .keys(&["<Alt>Left"])
                .when(has_page(|s| s.history.borrow().can_go_back())),
            Command::new("forward", "Forward", Navigation, self.call(|s| s.step(History::forward)))
                .keys(&["<Alt>Right"])
                .when(has_page(|s| s.history.borrow().can_go_forward())),
            Command::new(
                "parent",
                "Go to the folder above",
                Navigation,
                self.call(move |s| {
                    let catalog = s.context.data.catalog();
                    let above = folder_of(s).and_then(|id| places::ancestors(&catalog, id).pop());
                    if let Some(id) = above {
                        s.open(Item::Folder(id));
                    }
                }),
            )
            .keys(&["<Alt>Up"])
            .when(on_folder()),
            Command::new("next-pane", "Next pane", Navigation, self.call(|s| s.focus_next_pane()))
                .keys(&["F6"]),
            Command::new(
                "focus-view",
                "Go to the content",
                Navigation,
                self.call(|s| s.focus_view()),
            ),
            Command::new(
                "star",
                "Star or unstar this folder",
                Navigation,
                self.call(move |s| {
                    if let Some(id) = folder_of(s) {
                        s.toggle_star(Item::Folder(id));
                    }
                }),
            )
            .keys(&["<Control>d"])
            .also("favorite favorite pin")
            .when(on_folder()),
            Command::new(
                "view-pending",
                "Pending edits",
                Navigation,
                self.call(|s| {
                    s.go(Page::Pending);
                }),
            )
            .also("conflicts unsent failed"),
            Command::new(
                "toggle-sidebar",
                "Show or hide the sidebar",
                ViewGroup,
                self.call(|s| {
                    s.outer.set_show_sidebar(!s.outer.shows_sidebar());
                }),
            )
            .keys(&["<Shift>F9"]),
            Command::new(
                "toggle-detail",
                "Show or hide the detail pane",
                ViewGroup,
                self.call(|s| s.toggle_detail()),
            )
            .keys(&["F9"])
            .when(has_task()),
            Command::new(
                "filter",
                "Filter this view",
                ViewGroup,
                self.call(|s| {
                    s.filter_bar.focus_text();
                }),
            )
            .keys(&["<Control>f"])
            .when(has_page(|s| s.shown.get().is_some())),
            Command::new(
                "toggle-density",
                "Switch between compact and comfortable rows",
                ViewGroup,
                self.call(|s| {
                    s.context.prefs.update(|prefs| {
                        prefs.density = match prefs.density {
                            Density::Compact => Density::Comfortable,
                            Density::Comfortable => Density::Compact,
                        };
                    })
                }),
            )
            .also("density row height"),
            Command::new(
                "new-task",
                "New task",
                Tasks,
                self.call(|s| s.new_task(Draft::default())),
            )
            .keys(&["<Control>n"])
            .also("create add"),
            Command::new(
                "new-subtask",
                "New subtask",
                Tasks,
                self.call(|s| {
                    if let Some(parent) = s.subject() {
                        s.new_task(Draft { parent: Some(parent), ..Draft::default() });
                    }
                }),
            )
            .keys(&["<Shift><Control>n"])
            .also("create add child")
            .when(has_task()),
            Command::new(
                "open-in-wrike",
                "Open in Wrike",
                Tasks,
                self.call(|s| s.with_permalink(s.linked_item(), Self::open_link)),
            )
            .keys(&["<Shift><Control>o"])
            .also("browser web")
            .when(has_page(|s| s.subject().is_some() || s.shown.get() != Some(ViewKind::MyWork))),
            Command::new(
                "copy-link",
                "Copy link",
                Tasks,
                self.call(|s| s.with_permalink(s.linked_item(), Self::copy_link)),
            )
            .keys(&["<Shift><Control>c"])
            .also("url permalink")
            .when(has_page(|s| s.subject().is_some() || s.shown.get() != Some(ViewKind::MyWork))),
        ];
        let views = [
            (ViewKind::MyWork, "view-my-work", "<Control>1"),
            (ViewKind::Table, "view-table", "<Control>2"),
            (ViewKind::Board, "view-board", "<Control>3"),
            (ViewKind::Gantt, "view-gantt", "<Control>4"),
            (ViewKind::Calendar, "view-calendar", "<Control>5"),
        ];
        for (kind, id, key) in views {
            let title = format!("Go to {}", kind.title());
            let run = self.call(move |s| {
                s.switch_view(kind);
                s.focus_view();
            });
            all.push(Command::new(id, title, Navigation, run).keys(&[key]));
        }
        all
    }
}

fn max_width(width: f64) -> adw::Breakpoint {
    adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        width,
        adw::LengthUnit::Sp,
    ))
}
