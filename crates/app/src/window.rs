//! The main window: puts the parts together and moves between pages.

mod commands;
mod folders;
mod keys;
mod pages;
mod panes;
mod tasks;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use model::{FolderId, Scope, Task, TaskId, ViewSettings};
use ui_kit::{
    Command, CommandGroup, Density, DetailView, Draft, Edits, FilterBar, LiveData, Navigate,
    Notice, Position, Prefs, Selection, Signal, ThemeFile, Toasts, View, ViewContext, ViewKind,
    ViewOptions, icon_button, max_width, places, pop_at,
};

use crate::account::Account;
use crate::commands::{Registry, SIDEBAR, TASK, VIEW};
use crate::header::Header;
use crate::history::{History, Page, Place};
use crate::local::{Item, Local, Visit};
use crate::pages::RecentPage;
use crate::palette::{CommandPalette, Mode};
use crate::pending::PendingPage;
use crate::saved_views::SavedViews;
use crate::sidebar::{Action, Sidebar, Target};
use crate::{sync_button, views};

/// Below these widths, in units that grow with the text size, panes start to overlap.
/// They avoid a third, half and two thirds of common screens, which tiling compositors use.
const DETAIL_OVERLAPS: f64 = 1199.0;
const SIDEBAR_OVERLAPS: f64 = 859.0;
const ONE_PANE: f64 = 599.0;
/// In the same units. With text of one and a half times the size, it still fits into 360 pixels.
const SIDEBAR_WIDTH: f64 = 236.0;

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
    /// The options of another folder are being put in place.
    loading: Cell<bool>,
    header: Header,
    filter_bar: FilterBar,
    saved_views: SavedViews,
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
    /// `None` in the demo.
    account: Option<Rc<dyn Account>>,
    signed_out: Signal<()>,
    /// The folders above the open one, outermost first.
    above: RefCell<Vec<FolderId>>,
    expected: Cell<Option<folders::Expected>>,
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
                Page::Folder(id, known.unwrap_or_else(|| shell.view_for(id)))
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
        account: Option<Rc<dyn Account>>,
    ) -> Self {
        let session = local.session();
        let (width, height) = session.size.unwrap_or((1440, 900));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Shrike")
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
            loading: Cell::new(false),
            header: Header::new(&folder_views, data.clock()),
            filter_bar: FilterBar::new(&context.options, &data),
            saved_views: SavedViews::new(&data, &context.options),
            sidebar: Sidebar::new(&data),
            palette: CommandPalette::new(&data, &local, &registry),
            notice: Notice::new(),
            recent: RecentPage::new(&local, &data),
            pending: PendingPage::new(&data),
            pages: gtk::Stack::builder().vexpand(true).build(),
            bottom_bar: adw::ViewSwitcherBar::builder().stack(&folder_views).build(),
            folder_views,
            outer: adw::OverlaySplitView::builder()
                .min_sidebar_width(SIDEBAR_WIDTH)
                .max_sidebar_width(SIDEBAR_WIDTH)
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
            account,
            signed_out: Signal::new(),
            above: RefCell::default(),
            expected: Cell::new(None),
            toasts,
            registry,
            context,
        });
        navigator.0.replace(Rc::downgrade(&shell));
        shell.build(&overlay);
        shell.registry.install(shell.commands());
        shell.leave_letters_to_entries(app);
        shell.quit_from_anywhere();
        shell.close_sidebar_first();
        let pages = shell.pages.clone();
        shell.registry.install_for(TASK, shell.task_commands(), pages.upcast_ref());
        let sidebar = shell.sidebar.widget();
        shell.registry.install_for(SIDEBAR, shell.sidebar_commands(), sidebar);
        shell.menu.set_menu_model(Some(&shell.registry.menu(&[
            &["new-task", "new-folder", "sync-now"],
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

    /// Shows a short message.
    pub fn tell(&self, text: &str) {
        self.shell.toasts.info(text);
    }

    /// The user signed out, so the window has nothing to show any more.
    pub fn on_signed_out(&self, f: impl Fn() + 'static) {
        self.shell.signed_out.connect(move |()| f()).tie(&self.shell.window);
    }

    /// Hides the window, and has everything in it saved: what is being typed, drafts, and where
    /// the user was. Await [`ui_kit::all_saved`] before it is destroyed.
    pub fn let_go(&self) {
        ui_kit::forget_problems();
        let window = &self.shell.window;
        // A field saves what is in it when it loses the focus, and a form when it is closed.
        gtk::prelude::GtkWindowExt::set_focus(window, gtk::Widget::NONE);
        self.shell.close_dialogs();
        self.shell.save_session();
        window.set_visible(false);
    }

    /// Shows the window again, because something is not saved. Whether to end all the same.
    pub async fn ask_to_lose(&self, error: &str) -> bool {
        let window = &self.shell.window;
        window.present();
        let dialog = adw::AlertDialog::builder()
            .heading("Not everything is saved")
            .body(format!(
                "{error}\n\nIf you close Shrike now, what you did last is lost. Keep it \
                 open to correct the problem, or to copy what you wrote."
            ))
            .build();
        dialog.add_responses(&[("keep", "Keep open"), ("close", "Close anyway")]);
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("keep");
        let lose = dialog.choose_future(Some(window)).await == "close";
        if lose {
            window.set_visible(false);
        }
        lose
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
        self.header.adapt(&content, &self.bottom_bar, self.saved_views.button());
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
        page.add_bottom_bar(&new_folder_button());
        page.set_widget_name("sidebar");
        page.upcast()
    }

    fn build_detail(&self) -> gtk::Widget {
        let close = icon_button("pane-end-symbolic", "Hide the detail pane");
        close.set_action_name(Some("win.toggle-detail"));
        close.set_widget_name("close-detail");
        let open = icon_button("adw-external-link-symbolic", "Open in Wrike");
        // Not the command, which is about the selection. There is no doubt which task this shows.
        let open_page = self.call(|s| {
            s.with_permalink(s.open_task.get().map(Item::Task), Self::open_link);
        });
        open.connect_clicked(move |_| open_page());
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
            let breakpoint = max_width(&self.window, width);
            breakpoint.add_setter(&self.inner, "collapsed", Some(&true.to_value()));
            if width <= SIDEBAR_OVERLAPS {
                breakpoint.add_setter(&self.outer, "collapsed", Some(&true.to_value()));
            }
            if width <= ONE_PANE {
                let all = 10_000.0_f64.to_value();
                breakpoint.add_setter(&self.inner, "max-sidebar-width", Some(&all));
                let whole = 1.0_f64.to_value();
                breakpoint.add_setter(&self.inner, "sidebar-width-fraction", Some(&whole));
                // It grows with the text, and with large text it would be wider than the window.
                let least = SIDEBAR_WIDTH.to_value();
                breakpoint.add_setter(&self.inner, "min-sidebar-width", Some(&least));
            }
            self.window.add_breakpoint(breakpoint);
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
                match (action, item) {
                    (Action::NewFolder, Item::Folder(id)) => shell.new_folder(Some(id), Some(id)),
                    (Action::Rename, Item::Folder(id)) => shell.rename_folder(id, Some(id)),
                    (Action::Delete, Item::Folder(id)) => shell.delete_folder(id),
                    // Only folders have these.
                    (Action::NewFolder | Action::Rename | Action::Delete, Item::Task(_)) => {}
                    (Action::Star, _) => shell.toggle_star(item),
                    (Action::OpenInWrike, _) => shell.with_permalink(Some(item), Self::open_link),
                    (Action::CopyLink, _) => shell.with_permalink(Some(item), Self::copy_link),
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
        let toggled = self.call(|s| {
            s.sidebar_toggled();
            if !s.outer.is_collapsed() {
                let hidden = !s.outer.shows_sidebar();
                s.local.update_session(|session| session.sidebar_hidden = hidden);
            }
        });
        self.outer.connect_show_sidebar_notify(move |_| toggled());
        // What can be done to a folder there depends on the row.
        let moved = self.call(|s| {
            if s.has_focus_in(s.outer.sidebar()) {
                s.registry.refresh();
            }
        });
        self.window.connect_focus_widget_notify(move |_| moved());
        for property in ["collapsed", "show-sidebar"] {
            let header = self.header.clone();
            header.sidebar_changed(&self.outer);
            self.outer.connect_notify_local(Some(property), move |outer, _| {
                header.sidebar_changed(outer);
            });
        }

        if !data.clock().is_fixed() {
            // "Synced 8 s ago" has to move on by itself, but only while someone can see it.
            let tick = self.call(|s| {
                if s.window.is_active() {
                    s.header.sync.set(&s.context.data);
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

    fn save_session(&self) {
        let window = &self.window;
        self.local.update_session(|session| {
            session.maximized = window.is_maximized();
            session.size = Some(window.default_size());
            session.expanded = self.sidebar.expanded();
        });
        self.local.save_session();
    }

    fn close_dialogs(&self) {
        // First the list, because it changes meanwhile.
        let open: Vec<_> = self.window.dialogs().iter::<adw::Dialog>().flatten().collect();
        for dialog in open.iter().rev() {
            dialog.force_close();
        }
    }

    // Tasks

    fn open(&self, item: Item) {
        match item {
            Item::Folder(id) if self.context.data.catalog().folders.contains_key(&id) => {
                self.go(Page::Folder(id, self.view_for(id)));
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
        self.name_task(task, true);
    }

    /// Says above the detail pane where the task is, and adds it to the recent items if it was
    /// opened just now.
    fn name_task(&self, task: TaskId, is_visit: bool) {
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
            if is_visit {
                let title = detail.task.title;
                this.local.visited(Visit { item: Item::Task(task), title, location });
            }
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
        self.leave_lost_folder();
        self.show_title();
        self.show_expected();
        if self.history.borrow().current() == Some(Page::Recent) {
            self.recent.update();
        }
        if let Some(task) = self.open_task.get() {
            self.name_task(task, false);
        }
    }

    fn update_sidebar(&self) {
        let catalog = self.context.data.catalog();
        let recent = self.local.recent(&catalog);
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
        self.header.sync.set(data);
        sync_button::show_notice(&self.notice, data);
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

    fn show_shortcuts(&self) {
        // Views that were not opened yet are built now, so that their keys are listed.
        let all = ViewKind::FOLDER.into_iter().chain([ViewKind::MyWork]);
        let more = all.flat_map(|kind| self.view(kind).commands()).collect();
        self.registry.shortcuts(more).present(Some(&self.window));
    }

    fn show_about(&self) {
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

    /// Ctrl+Z in a text field undoes typing, everywhere else it undoes the last edit.
    fn undo_or(&self, text_action: &str, otherwise: fn(&Edits)) {
        let focus = gtk::prelude::RootExt::focus(&self.window);
        let text = focus.filter(|focus| focus.is::<gtk::Text>() || focus.is::<gtk::TextView>());
        match text {
            Some(text) => text.activate_action(text_action, None).unwrap_or_default(),
            None => otherwise(&self.context.edits),
        }
    }
}

/// Always in sight below the tree, however long that is, because a menu on a right click has to be
/// known first.
fn new_folder_button() -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    content.append(&gtk::Image::from_icon_name("list-add-symbolic"));
    content.append(&gtk::Label::new(Some("New folder")));
    let button = gtk::Button::builder()
        .child(&content)
        .action_name("win.new-folder")
        .css_classes(["flat", "new-folder"])
        .build();
    button.set_widget_name("new-folder");
    ui_kit::describe::set_label(&button, "New folder");
    button
}
