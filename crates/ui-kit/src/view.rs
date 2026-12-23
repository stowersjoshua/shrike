//! What a view gets from the application, and what it must offer.
//!
//! A view crate exports `pub fn new(context: ViewContext) -> Rc<dyn View>` and nothing else that
//! the application needs. The application owns the header, the filter bar, navigation, history
//! and the detail pane; the view fills the space below the filter bar.

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;

use model::{Attachment, AttachmentId, Property, Scope, TaskId, ViewSettings};
use serde::{Deserialize, Serialize};

use crate::{Command, Edits, LiveData, Prefs, Selection, Signal, Subscription};

/// The views a scope can be shown in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ViewKind {
    MyWork,
    Table,
    Board,
    Gantt,
    Calendar,
}

impl ViewKind {
    /// The ones that show a folder, in the order of the switcher.
    pub const FOLDER: [Self; 4] = [Self::Table, Self::Board, Self::Gantt, Self::Calendar];

    /// Name of the page and of its golden scenes.
    pub fn id(self) -> &'static str {
        match self {
            Self::MyWork => "my-work",
            Self::Table => "table",
            Self::Board => "board",
            Self::Gantt => "gantt",
            Self::Calendar => "calendar",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        [Self::MyWork, Self::Table, Self::Board, Self::Gantt, Self::Calendar]
            .into_iter()
            .find(|kind| kind.id() == id)
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::MyWork => "My Work",
            Self::Table => "Table",
            Self::Board => "Board",
            Self::Gantt => "Gantt",
            Self::Calendar => "Calendar",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::MyWork => "my-work-symbolic",
            Self::Table => "view-table-symbolic",
            Self::Board => "view-board-symbolic",
            Self::Gantt => "view-gantt-symbolic",
            Self::Calendar => "view-calendar-symbolic",
        }
    }
}

/// Everything a view works with. Cheap to clone; clones share state.
#[derive(Clone)]
pub struct ViewContext {
    /// The tasks of the current scope, the catalog, and the clock.
    pub data: LiveData,
    /// Shared between views. Use it instead of a selection of your own.
    pub selection: Selection,
    /// The only way to change data.
    pub edits: Edits,
    /// Filter, sorting, grouping and columns of the current scope.
    pub options: ViewOptions,
    pub prefs: Prefs,
    pub navigate: Rc<dyn Navigate>,
}

impl fmt::Debug for ViewContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewContext").field("data", &self.data).finish_non_exhaustive()
    }
}

/// Going elsewhere. The application implements this; tests can use [`NoNavigation`].
pub trait Navigate {
    /// Shows the task in the detail pane, for Enter or a double click.
    fn open_task(&self, task: TaskId);

    /// Shows a folder or My Work, in the given view or the one used there last.
    fn open_scope(&self, scope: Scope, view: Option<ViewKind>);

    /// Asks for a new task, with these fields already filled in.
    fn new_task(&self, draft: Draft);

    /// Shows pictures and texts over the whole window, one after the other.
    fn show_files(&self, _: FilesToShow) {}
}

/// The files of a task, to look at one after the other.
#[derive(Clone)]
pub struct FilesToShow {
    pub task: TaskId,
    /// In the order in which the user sees them.
    pub files: Vec<Attachment>,
    /// The first one to show.
    pub first: AttachmentId,
    /// Called at the end with the file that was shown last, to give the focus back to its row.
    pub closed: Rc<dyn Fn(AttachmentId)>,
}

impl fmt::Debug for FilesToShow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilesToShow")
            .field("task", &self.task)
            .field("first", &self.first)
            .finish_non_exhaustive()
    }
}

/// What is already known about a task to create, such as the column whose + was clicked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub title: String,
    pub folder: Option<model::FolderId>,
    pub parent: Option<TaskId>,
    pub status: Option<model::StatusId>,
    pub schedule: Option<model::Schedule>,
    pub assignees: Vec<model::ContactId>,
}

/// Navigation that goes nowhere, for tests of a single view.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoNavigation;

impl Navigate for NoNavigation {
    fn open_task(&self, _: TaskId) {}
    fn open_scope(&self, _: Scope, _: Option<ViewKind>) {}
    fn new_task(&self, _: Draft) {}
}

/// Scroll position, to restore when the user comes back. The meaning is up to the view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

/// One way to show the tasks of a scope.
pub trait View {
    fn kind(&self) -> ViewKind;

    /// The content. Always the same widget; it is built once and kept.
    fn widget(&self) -> gtk::Widget;

    /// Another scope is shown now. Its tasks arrive later through [`LiveData::on_tasks`].
    /// Forget what belongs to the old one, such as expanded rows.
    fn set_scope(&self, scope: Scope);

    /// Called when the view is shown or hidden. While hidden, remember that something changed
    /// but do not rebuild; five views updating at once would be felt.
    fn set_visible(&self, visible: bool);

    /// Moves the keyboard focus to the content, so that keys work right away.
    fn focus(&self);

    /// View-specific controls at the end of the filter bar, such as "Weeks" and "Today".
    fn toolbar(&self) -> Vec<gtk::Widget> {
        Vec::new()
    }

    /// Options shown by the button at the end of the filter bar, such as columns.
    fn settings_popover(&self) -> Option<gtk::Popover> {
        None
    }

    /// What the user chose in this view alone for the current scope, such as the lanes of a board.
    /// It goes into a saved view, next to the [`ViewOptions`] that all views share. `None` if
    /// there is no such choice, or while it is still being read.
    fn arrangement(&self) -> Option<serde_json::Value> {
        None
    }

    /// Brings back an [`arrangement`](Self::arrangement), for a saved view that was opened. Keep
    /// it like a choice of the user. It may come from an older or newer version, so ignore what
    /// cannot be read, and it may come right after [`set_scope`](Self::set_scope), so do not
    /// overwrite it with what is being read for the scope.
    fn arrange(&self, _: &serde_json::Value) {}

    /// Commands for the palette, the shortcuts window and the keyboard. Asked for each time the
    /// view is shown.
    ///
    /// The application already has S, A, D, P and L for the status, assignees, due date,
    /// importance and location of the selected tasks. A view only has to offer an
    /// [`anchor`](Self::anchor); if it uses one of these letters itself, its own command wins.
    fn commands(&self) -> Vec<Command> {
        Vec::new()
    }

    /// Where this property of the task is on screen, so that a picker opened by a key appears next
    /// to what it changes. If the view does not show the property, the place of the task itself.
    /// The rectangle is in the coordinates of the widget.
    fn anchor(&self, _: TaskId, _: Property) -> Option<(gtk::Widget, gtk::gdk::Rectangle)> {
        None
    }

    fn position(&self) -> Position {
        Position::default()
    }

    /// Goes back to an earlier position, now or as soon as the tasks are loaded.
    fn restore(&self, _: Position) {}
}

/// The pane that shows one task. Implemented by `ui-detail`.
pub trait DetailView {
    fn widget(&self) -> gtk::Widget;

    /// Shows this task, or nothing. The backend's [`model::Backend::detail`] has the content.
    fn set_task(&self, task: Option<TaskId>);

    fn focus(&self);

    fn commands(&self) -> Vec<Command> {
        Vec::new()
    }

    /// Calls `f` when the content of a task has arrived, and with it other commands are possible.
    fn on_ready(&self, _f: Box<dyn Fn()>) {}
}

/// How the current scope is filtered, sorted and grouped. Saved per scope by the application.
#[derive(Clone, Debug)]
pub struct ViewOptions {
    value: Rc<RefCell<ViewSettings>>,
    changed: Signal<()>,
}

impl ViewOptions {
    pub fn new(value: ViewSettings) -> Self {
        Self { value: Rc::new(RefCell::new(value)), changed: Signal::new() }
    }

    pub fn get(&self) -> ViewSettings {
        self.value.borrow().clone()
    }

    pub fn set(&self, value: ViewSettings) {
        self.update(|old| *old = value);
    }

    pub fn update(&self, change: impl FnOnce(&mut ViewSettings)) {
        let mut value = self.get();
        change(&mut value);
        if *self.value.borrow() != value {
            self.value.replace(value);
            self.changed.emit(&());
        }
    }

    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.changed.connect(move |()| f())
    }
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self::new(ViewSettings::default())
    }
}
