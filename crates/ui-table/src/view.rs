//! The view: what is listed, and keeping it up to date without moving anything under the user.

mod source;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::{Rc, Weak};

use gtk::glib;
use gtk::prelude::*;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use model::query::{self, Key, Section, When};
use model::{Property, Scope, Sort, StatusGroup, SyncState, Task, TaskId, TaskSet, ViewSettings};
use ui_kit::{Command, Load, Position, View, ViewContext, ViewKind, add_way_out, empty_state};

use crate::bar::{Bulk, Tools};
use crate::change::can_add_to;
use crate::columns::{self, Columns, Layout};
use crate::content::{Cell as Shown, Content, Kind, Tone, cell, is_editable, path};
use crate::editing::Editing;
use crate::grid::{Grid, Press, Source};
use crate::header::Ask;
use crate::lines::{Folds, Line, LineKey, Lines, from_groups};
use crate::row::Zone;

/// What the user typed into the row that adds a task, and has not stored yet.
pub type Drafts = HashMap<(Scope, Option<Key>), String>;

pub struct TableView {
    pub this: Weak<Self>,
    pub kind: ViewKind,
    pub cx: ViewContext,
    pub root: gtk::Overlay,
    stack: gtk::Stack,
    empty: adw::Bin,
    pub grid: Grid,
    pub tools: Tools,
    pub bulk: Bulk,
    zone: TimeZone,
    /// The day the lines were made for.
    day: Cell<Date>,
    pub folds: RefCell<Folds>,
    /// The columns as they are drawn, which is ahead of the options while one is resized.
    pub columns: RefCell<Columns>,
    settings: RefCell<ViewSettings>,

    pub cursor: RefCell<Option<LineKey>>,
    /// Where the cursor was last seen, for when its line is gone.
    pub cursor_line: Cell<usize>,
    pub column: Cell<usize>,
    /// The other end of a selection made with Shift.
    pub range_from: RefCell<Option<LineKey>>,
    /// The user picked tasks one by one. Moving the cursor must not lose them.
    pub picked: Cell<bool>,
    /// True while this view changes the shared selection.
    pub selecting: Cell<bool>,
    /// Selected from elsewhere, but not listed yet.
    awaited: Cell<Option<TaskId>>,

    /// Where subtasks are whose parent is not in My Work. `None` while it is looked up.
    parents: RefCell<HashMap<TaskId, Option<Shown>>>,

    pub editing: RefCell<Option<Rc<Editing>>>,
    pub drafts: RefCell<Drafts>,

    visible: Cell<bool>,
    stale: Cell<bool>,
    wanted: Cell<Option<Position>>,
}

impl fmt::Debug for TableView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TableView").field("kind", &self.kind).finish_non_exhaustive()
    }
}

impl TableView {
    pub fn build(kind: ViewKind, cx: ViewContext) -> Rc<Self> {
        let my_work = kind == ViewKind::MyWork;
        let grid = Grid::new(my_work, cx.prefs.get().density.row_height());
        grid.set_widget_name("table");
        ui_kit::describe::set_label(&grid, kind.title());
        let scroller = gtk::ScrolledWindow::builder().child(&grid).build();
        let empty = adw::Bin::new();
        let stack = gtk::Stack::builder().css_classes(["table-view"]).build();
        stack.add_named(&scroller, Some("table"));
        stack.add_named(&empty, Some("empty"));
        let root = gtk::Overlay::builder().child(&stack).build();
        root.set_widget_name(kind.id());
        let now = cx.data.clock().now();
        let settings = cx.options.get();

        let this = Rc::new_cyclic(|this: &Weak<Self>| {
            let tools = Tools::new(this, &cx, my_work);
            let bulk = Bulk::new(this);
            Self {
                this: this.clone(),
                kind,
                root,
                stack,
                empty,
                grid,
                tools,
                bulk,
                zone: now.time_zone().clone(),
                day: Cell::new(now.date()),
                folds: RefCell::default(),
                columns: RefCell::default(),
                settings: RefCell::new(settings),
                cursor: RefCell::default(),
                cursor_line: Cell::new(0),
                column: Cell::new(0),
                range_from: RefCell::default(),
                picked: Cell::new(false),
                selecting: Cell::new(false),
                awaited: Cell::new(None),
                parents: RefCell::default(),
                editing: RefCell::default(),
                drafts: RefCell::default(),
                visible: Cell::new(false),
                stale: Cell::new(true),
                wanted: Cell::new(None),
                cx,
            }
        });
        this.root.add_overlay(this.bulk.widget());
        this.connect();
        this
    }

    /// A callback that does nothing once the view is gone.
    pub fn call(&self, f: impl Fn(&Rc<Self>) + 'static) -> impl Fn() + 'static {
        let weak = self.this.clone();
        move || {
            if let Some(this) = weak.upgrade() {
                f(&this);
            }
        }
    }

    pub fn is_my_work(&self) -> bool {
        self.kind == ViewKind::MyWork
    }

    fn connect(&self) {
        let source: Weak<dyn Source> = self.this.clone() as Weak<dyn Source>;
        self.grid.set_source(source);
        let data = &self.cx.data;
        let update = self.call(|this| this.update());
        data.on_tasks(move |_| update()).tie(&self.root);
        let forget = self.this.clone();
        data.on_any_task(move |ids| {
            if let Some(this) = forget.upgrade() {
                // An empty list means that anything may have changed.
                this.parents.borrow_mut().retain(|id, _| !ids.is_empty() && !ids.contains(id));
            }
        })
        .tie(&self.root);
        data.on_catalog(self.call(|this| this.update())).tie(&self.root);
        self.cx.options.on_change(self.call(|this| this.options_changed())).tie(&self.root);
        self.cx.selection.on_change(self.call(|this| this.selection_changed())).tie(&self.root);
        self.cx
            .prefs
            .on_change(self.call(|this| {
                this.grid.set_row_height(this.cx.prefs.get().density.row_height());
            }))
            .tie(&self.root);
        if let Some(header) = self.grid.header() {
            let weak = self.this.clone();
            header.on_ask(move |ask| {
                if let Some(this) = weak.upgrade() {
                    this.header_asks(ask);
                }
            });
        }
        self.connect_keys();
        // "Today" is another day after midnight, also if nothing else changes.
        let weak = self.this.clone();
        glib::timeout_add_seconds_local(60, move || {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            if this.cx.data.clock().today() != this.day.get() {
                this.update();
            }
            glib::ControlFlow::Continue
        });
    }

    fn options_changed(&self) {
        let new = self.cx.options.get();
        let old = self.settings.replace(new.clone());
        let same_lines = old.filter == new.filter
            && old.sort == new.sort
            && old.group == new.group
            && old.show_completed == new.show_completed;
        if same_lines {
            self.show_columns();
            self.tools.show(self);
            return;
        }
        if old.group != new.group {
            // The closed groups are not there any more.
            self.folds.borrow_mut().sections.clear();
        }
        // Another arrangement is read from the top, unless the user was at some task.
        let seen =
            self.cursor_task().is_some() && self.grid.visible().contains(&self.cursor_line.get());
        self.wanted.set(Some(Position::default()));
        self.update();
        if seen && self.cursor.borrow().is_some() {
            self.grid.reveal(self.cursor_line.get());
        }
    }

    /// Something changed. Lists everything anew, now or when the view is shown.
    pub fn update(&self) {
        if self.visible.get() {
            self.stale.set(false);
            self.rebuild();
        } else {
            self.stale.set(true);
        }
    }

    fn scope_folder(&self) -> Option<model::FolderId> {
        match self.cx.data.scope() {
            Some(Scope::Folder(id)) => Some(id),
            _ => None,
        }
    }

    pub fn show_columns(&self) {
        let catalog = self.cx.data.catalog();
        let columns = columns::shown(&self.settings.borrow(), &catalog, self.scope_folder());
        self.column.set(self.column.get().min(columns.len().saturating_sub(1)));
        if let Some(header) = self.grid.header() {
            let sort = match self.settings.borrow().sort {
                Sort::By { property, descending } => columns
                    .iter()
                    .position(|(shown, _)| *shown == property)
                    .map(|column| (column, descending)),
                Sort::Manual => None,
            };
            header.set_sort(sort);
        }
        self.columns.replace(columns);
        self.grid.refresh(true);
    }

    fn list(&self, set: &TaskSet) -> Lines {
        let catalog = self.cx.data.catalog();
        let today = self.cx.data.clock().today();
        self.day.set(today);
        let cx = query::Context {
            catalog: &catalog,
            today,
            zone: &self.zone,
            first_weekday: ui_kit::first_weekday(),
        };
        let settings = self.settings.borrow();
        let folds = self.folds.borrow();
        if self.is_my_work() {
            let table = from_groups(query::my_work(&set.tasks, &settings.filter, &cx));
            Lines::new(table, &set.tasks, &folds, |section| {
                section.is_some_and(|section| {
                    matches!(section.label.key, Key::When(When::Today) | Key::Empty)
                })
            })
        } else {
            let table = query::table(&set.tasks, &settings, &cx);
            let folder = self.scope_folder().is_some();
            let can_add = |section: Option<&Section>| {
                folder && section.is_none_or(|section| can_add_to(&section.label.key))
            };
            Lines::new(table, &set.tasks, &folds, can_add)
        }
    }

    pub fn rebuild(&self) {
        self.show_columns();
        let set = self.cx.data.tasks();
        // Before the tasks are there, a row to add one would only flicker.
        let ready = self.cx.data.load() != Load::Loading;
        let lines = Rc::new(if ready { self.list(&set) } else { Lines::default() });
        self.forget_hidden(&lines, &set);
        self.show_state(&lines, &set);
        drop(set);

        let old = self.grid.lines();
        let y = match self.wanted.get().filter(|_| ready) {
            Some(wanted) => {
                self.wanted.set(None);
                Some(wanted.y)
            }
            None => self.keep_in_place(&old, &lines),
        };
        self.grid.set_lines(lines.clone(), y);
        self.follow_cursor(&lines);
        self.follow_editor(&lines);
        self.tools.show(self);
        self.show_bulk();
    }

    /// Where to scroll so that what the user looks at stays where it is.
    ///
    /// Each line on screen votes with how far it moved. The middle vote wins, so that a task that
    /// moved elsewhere does not take the others along.
    fn keep_in_place(&self, old: &Lines, new: &Lines) -> Option<f64> {
        let y = self.grid.scrolled().1;
        if y == 0 || new.len() == 0 {
            return None;
        }
        let heights = self.grid.heights();
        let mut moves: Vec<i32> = self
            .grid
            .visible()
            .filter_map(|line| {
                let now = new.find(&old.key(line)?)?;
                Some(new.top(now, heights) - old.top(line, heights))
            })
            .collect();
        moves.sort_unstable();
        let moved = *moves.get(moves.len() / 2)?;
        (moved != 0).then(|| f64::from(y + moved))
    }

    /// Selected tasks that are not listed any more must not be changed along with the others.
    fn forget_hidden(&self, lines: &Lines, set: &TaskSet) {
        let selection = &self.cx.selection;
        if selection.is_empty() && selection.cursor().is_none() {
            return;
        }
        let listed: HashSet<TaskId> = lines
            .table
            .rows
            .iter()
            .filter_map(|row| set.tasks.get(row.task))
            .map(|task| task.id)
            .collect();
        if self.awaited.get().is_some_and(|id| listed.contains(&id)) {
            let id = self.awaited.take();
            if let Some(line) = id.and_then(|id| lines.line_of(id)) {
                self.cursor.replace(lines.key(line));
                self.cursor_line.set(line);
                self.grid.reveal(line);
            }
        }
        let awaited = self.awaited.get();
        self.selecting.set(true);
        selection.retain(|id| listed.contains(&id) || awaited == Some(id));
        self.selecting.set(false);
    }

    fn follow_cursor(&self, lines: &Lines) {
        let key = self.cursor.borrow().clone();
        let Some(key) = key else {
            if self.grid.has_focus() {
                self.focus_first();
            }
            return;
        };
        if let Some(line) = lines.find(&key) {
            self.cursor.replace(lines.key(line));
            self.cursor_line.set(line);
        } else if lines.len() > 0 {
            // The task is done or gone. The next one takes its place, but is not selected: the
            // user has not looked at it yet.
            let at = self.cursor_line.get().min(lines.len() - 1);
            let next = (at..lines.len()).chain((0..at).rev()).find(|l| lines.task(*l).is_some());
            let line = next.unwrap_or(at);
            self.cursor.replace(lines.key(line));
            self.cursor_line.set(line);
            let selection = &self.cx.selection;
            if selection.cursor().is_none() {
                self.selecting.set(true);
                selection.set(selection.ids(), lines.task(line));
                self.selecting.set(false);
            }
        } else {
            self.cursor.replace(None);
        }
        self.show_cursor();
    }

    /// The selection was changed, here or by another part of the application.
    fn selection_changed(&self) {
        if !self.visible.get() {
            return;
        }
        self.grid.refresh(false);
        if self.selecting.get() {
            self.show_bulk();
            return;
        }
        self.picked.set(self.cx.selection.len() > 1);
        self.range_from.replace(None);
        self.awaited.set(None);
        if let Some(id) = self.cx.selection.cursor()
            && self.cursor_task() != Some(id)
        {
            match self.grid.lines().line_of(id) {
                Some(line) => {
                    self.set_cursor(line);
                    self.grid.reveal(line);
                }
                None => self.awaited.set(Some(id)),
            }
        }
        self.show_bulk();
    }

    fn show_state(&self, lines: &Lines, set: &TaskSet) {
        let settings = self.settings.borrow().clone();
        let page = match self.cx.data.load() {
            Load::Loading => None,
            Load::Failed(error) => {
                let page = empty_state(
                    "dialog-warning-symbolic",
                    "The tasks could not be read",
                    &format!("{error}. They are still on this computer."),
                );
                let data = self.cx.data.clone();
                add_way_out(&page, "Try again", move || data.reload());
                Some(page)
            }
            Load::Ready if lines.table.matches > 0 => None,
            Load::Ready => Some(self.nothing(&settings, set)),
        };
        // An entry is never taken away while something is typed into it.
        let page = page.filter(|_| self.editing.borrow().is_none());
        let name = if page.is_some() { "empty" } else { "table" };
        let had_focus = self.has_focus();
        adw::prelude::BinExt::set_child(&self.empty, page.as_ref());
        self.stack.set_visible_child_name(name);
        if had_focus {
            self.focus();
        }
    }

    /// Says why there is nothing, and what to do about it.
    fn nothing(&self, settings: &ViewSettings, set: &TaskSet) -> adw::StatusPage {
        let is_filtered = settings.filter != model::Filter::default();
        let catalog = self.cx.data.catalog();
        if is_filtered {
            let page = empty_state(
                "edit-find-symbolic",
                "Nothing matches the filter",
                "No task here meets all of its conditions.",
            );
            let options = self.cx.options.clone();
            add_way_out(&page, "Clear filters", move || {
                options.update(|settings| settings.filter = model::Filter::default());
            });
            return page;
        }
        if self.is_my_work() {
            return empty_state(
                "object-select-symbolic",
                "Nothing to do",
                "Active tasks that are assigned to you appear here.",
            );
        }
        let is_done = |task: &Task| {
            let group = catalog.status_group(task.status);
            matches!(group, StatusGroup::Completed | StatusGroup::Canceled)
        };
        if set.tasks.iter().any(is_done) {
            let page = empty_state(
                "object-select-symbolic",
                "Everything here is done",
                "Completed and canceled tasks are hidden.",
            );
            let options = self.cx.options.clone();
            add_way_out(&page, "Show completed tasks", move || {
                options.update(|settings| settings.show_completed = true);
            });
            return page;
        }
        let page = empty_state(
            "view-list-symbolic",
            "No tasks yet",
            "New tasks in this folder appear here.",
        );
        let navigate = self.cx.navigate.clone();
        let folder = self.scope_folder();
        add_way_out(&page, "New task", move || {
            navigate.new_task(ui_kit::Draft { folder, ..Default::default() });
        });
        page
    }

    pub fn has_focus(&self) -> bool {
        let focus = self.root.root().and_then(|root| root.focus());
        focus.is_some_and(|focus| focus.is_ancestor(&self.stack))
    }

    /// The task of the cursor, if it is on one.
    pub fn cursor_task(&self) -> Option<TaskId> {
        match &*self.cursor.borrow() {
            Some(LineKey::Task { id, .. }) => Some(*id),
            _ => None,
        }
    }

    pub fn is_open(&self, key: &Key) -> bool {
        !self.folds.borrow().sections.contains(key)
    }

    pub fn active_count(&self) -> usize {
        self.grid.lines().table.matches
    }
}

impl View for TableView {
    fn kind(&self) -> ViewKind {
        self.kind
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    fn set_scope(&self, scope: Scope) {
        self.close_editor();
        self.folds.replace(Folds::default());
        self.cursor.replace(None);
        self.cursor_line.set(0);
        self.column.set(0);
        self.range_from.replace(None);
        self.picked.set(false);
        self.awaited.set(None);
        self.settings.replace(self.cx.options.get());
        self.wanted.set(Some(Position::default()));
        self.tools.saved.set_folder(match scope {
            Scope::Folder(id) => Some(id),
            Scope::MyWork => None,
        });
        self.update();
    }

    fn set_visible(&self, visible: bool) {
        if self.visible.replace(visible) == visible || !visible {
            return;
        }
        let is_new_day = self.day.get() != self.cx.data.clock().today();
        if self.stale.replace(false) || is_new_day {
            self.rebuild();
        }
        // Other views share the selection.
        self.selection_changed();
    }

    fn focus(&self) {
        if self.stack.visible_child_name().as_deref() == Some("empty") {
            self.empty.child_focus(gtk::DirectionType::TabForward);
        } else if let Some(editing) = self.editing.borrow().clone() {
            editing.editor.focus(false);
        } else {
            self.grid.grab_focus();
        }
    }

    fn toolbar(&self) -> Vec<gtk::Widget> {
        self.tools.widgets()
    }

    fn commands(&self) -> Vec<Command> {
        self.all_commands()
    }

    fn anchor(
        &self,
        task: TaskId,
        property: Property,
    ) -> Option<(gtk::Widget, gtk::gdk::Rectangle)> {
        self.anchor_of(task, property)
    }

    fn position(&self) -> Position {
        let (x, y) = self.grid.scrolled();
        Position { x: f64::from(x), y: f64::from(y) }
    }

    fn restore(&self, position: Position) {
        if self.cx.data.load() == Load::Ready && self.grid.lines().len() > 0 {
            self.wanted.set(None);
            self.grid.scroll_to(position.y);
        } else {
            self.wanted.set(Some(position));
        }
    }
}
