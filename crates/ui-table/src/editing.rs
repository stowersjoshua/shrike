//! Changing a value in its cell, and adding a task in the last row of a section.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::query::Key;
use model::{
    Edit, EditBatch, FieldKind, FieldValue, Property, Schedule, Scope, Side, Sort, Task, TaskId,
};
use ui_kit::Draft;
use ui_kit::change::submit;

use crate::change::{self, Typed, new_task};
use crate::cursor::Move;
use crate::drafts::Slot;
use crate::editor::{Editor, Leave};
use crate::lines::{Line, LineKey, Lines};
use crate::pick;
use crate::row::{PAD, text_start};
use crate::view::TableView;

/// An open entry.
#[derive(Debug)]
pub struct Editing {
    key: LineKey,
    column: usize,
    what: What,
    /// The task as it was last seen where the entry was opened. By the time it closes, something
    /// else may be shown.
    task: RefCell<Option<Task>>,
    pub editor: Editor,
    /// Being stored. A second Enter must not store it twice.
    busy: Cell<bool>,
    /// The task that was typed here last. The next one goes below it.
    created: Cell<Option<TaskId>>,
}

#[derive(Clone, Debug)]
enum What {
    Value {
        task: TaskId,
        typed: Typed,
        before: String,
    },
    /// The group it goes to, and where the text is kept until then.
    NewTask(Option<Key>, Slot),
}

impl TableView {
    /// The tasks that a change in a cell of this task applies to: all selected ones, if it is one
    /// of them.
    pub fn subjects_with(&self, id: TaskId) -> Vec<Task> {
        let selection = &self.cx.selection;
        let ids = if selection.contains(id) { selection.ids() } else { vec![id] };
        ids.into_iter().filter_map(|id| self.cx.data.task(id)).collect()
    }

    /// F2, or a click on a value.
    pub fn edit_cell(&self, line: usize, column: usize) {
        let Some(id) = self.grid.lines().task(line) else {
            self.start_adding(line);
            return;
        };
        let layout = self.grid.layout();
        let Some(place) = layout.places.get(column) else { return };
        let property = place.property;
        let catalog = self.cx.data.catalog();
        let typed = match property {
            Property::Title => Some(Typed::Title),
            Property::Duration => Some(Typed::Duration),
            Property::Field(field) => {
                let Some(known) = catalog.fields.get(&field).filter(|field| !field.read_only)
                else {
                    return;
                };
                match known.kind {
                    FieldKind::Checkbox => {
                        self.toggle_checkbox(id, known);
                        return;
                    }
                    FieldKind::Text
                    | FieldKind::Number { .. }
                    | FieldKind::Percentage { .. }
                    | FieldKind::Currency { .. }
                    | FieldKind::Duration => Some(Typed::Field(field)),
                    _ => None,
                }
            }
            _ => None,
        };
        self.grid.reveal_column(column);
        match typed {
            Some(typed) => self.start_typing(line, column, id, typed),
            None => {
                let tasks = self.subjects_with(id);
                if let Some(popover) = pick::property(property, tasks, &self.cx) {
                    let at = self.grid.cell_area(line, crate::row::Zone::Cell(column));
                    self.pop(&popover, self.grid.upcast_ref(), at);
                }
            }
        }
    }

    fn toggle_checkbox(&self, id: TaskId, field: &model::Field) {
        let tasks = self.subjects_with(id);
        let is_on = |task: &Task| task.fields.get(&field.id) == Some(&FieldValue::Checkbox(true));
        let on = !tasks.iter().find(|task| task.id == id).is_some_and(is_on);
        let to = Some(FieldValue::Checkbox(on));
        submit(&self.cx.edits, change::field(&tasks, field, &to));
    }

    fn start_typing(&self, line: usize, column: usize, id: TaskId, typed: Typed) {
        let lines = self.grid.lines();
        let (Some(task), Some(key)) = (self.cx.data.task(id), lines.key(line)) else { return };
        let layout = self.grid.layout();
        let Some(place) = layout.places.get(column) else { return };
        if let Typed::Field(field) = typed
            && change::is_unknown(&task, field)
        {
            // What is there would be lost.
            return;
        }
        let before = typed.text(&task);
        let indent = if column == 0 {
            let start = text_start(self.grid.row(line).as_ref(), &layout).x() as i32;
            (start - place.x - 9).max(0)
        } else {
            (PAD - 9).max(0)
        };
        let label = format!("{} of {}", place.name, task.title);
        let what = What::Value { task: id, typed, before: before.clone() };
        self.open_editor(key, line, column, what, (&label, &before, indent));
    }

    /// Opens the entry of a row that adds a task.
    pub fn start_adding(&self, line: usize) {
        let lines = self.grid.lines();
        let (Some(Line::Add(_)), Some(LineKey::Add(group))) = (lines.get(line), lines.key(line))
        else {
            return;
        };
        if self.is_my_work() {
            // A task needs a place, and here nothing says which.
            let today = self.cx.data.clock().today();
            let task = new_task("", None, group.as_ref(), today);
            let schedule = Some(task.schedule).filter(|s| *s != Schedule::UNSCHEDULED);
            let me = self.cx.data.catalog().me;
            let assignees = me.into_iter().collect();
            self.cx.navigate.new_task(Draft { schedule, assignees, ..Draft::default() });
            return;
        }
        let Some(slot) = self.slot(group.as_ref()) else { return };
        let text = self.drafts.get(&slot).unwrap_or_default();
        let layout = self.grid.layout();
        let indent = (layout.slot - 9).max(0);
        let key = LineKey::Add(group.clone());
        self.open_editor(key, line, 0, What::NewTask(group, slot), ("New task", &text, indent));
    }

    /// `N`: a new task in the section where the cursor is.
    pub fn add_here(&self) {
        let lines = self.grid.lines();
        let is_add = |line: &usize| matches!(lines.get(*line), Some(Line::Add(_)));
        let from = self.cursor_line.get();
        let line = (from..lines.len()).find(is_add).or_else(|| (0..from).rev().find(is_add));
        if let Some(line) = line {
            self.move_to(line, Move::Go);
            self.start_adding(line);
        }
    }

    fn open_editor(
        &self,
        key: LineKey,
        line: usize,
        column: usize,
        what: What,
        (label, text, indent): (&str, &str, i32),
    ) {
        if !self.put_away() {
            return;
        }
        let weak = self.this.clone();
        let editor = Editor::new(label, text, indent, move |leave| {
            if let Some(this) = weak.upgrade() {
                this.leave_editor(leave);
            }
        });
        let is_new = matches!(what, What::NewTask(..));
        if is_new || matches!(what, What::Value { typed: Typed::Title, .. }) {
            editor.check_spelling(self.cx.data.spelling());
        }
        let task = match &what {
            What::Value { task, .. } => self.cx.data.task(*task),
            What::NewTask(..) => None,
        };
        let (task, busy, created) = (RefCell::new(task), Cell::new(false), Cell::new(None));
        if let What::NewTask(_, slot) = &what {
            // While it is typed, so that not even a crash takes it.
            let (drafts, slot) = (self.drafts.clone(), slot.clone());
            editor.on_change(move |text| drafts.set(&slot, text));
        }
        let editing = Rc::new(Editing { key, column, what, task, editor, busy, created });
        self.editing.replace(Some(editing.clone()));
        self.grid.set_editor(Some((editing.editor.widget(), line, column)));
        self.grid.reveal(line);
        editing.editor.focus(!is_new);
    }

    /// Takes the entry away because something else comes in its place, and stores what is typed.
    /// `false` if it cannot be stored: then the entry says why and stays.
    pub fn put_away(&self) -> bool {
        let Some(editing) = self.editing.borrow().clone() else { return true };
        let text = editing.editor.text();
        match &editing.what {
            // On its way already, or refused, which is on screen.
            _ if editing.busy.get() => {}
            What::NewTask(_, slot) => self.drafts.set(slot, &text),
            What::Value { before, .. } if text == *before => {}
            What::Value { typed, .. } => {
                let task = editing.task.borrow().clone();
                let change = task.map(|t| typed.change(&text, &t, &self.cx.data.catalog()));
                match change {
                    Some(Ok(change)) => submit(&self.cx.edits, change),
                    Some(Err(problem)) => {
                        editing.editor.complain(&problem);
                        editing.editor.focus(false);
                        return false;
                    }
                    None => {}
                }
            }
        }
        self.close_editor();
        true
    }

    /// The view goes out of sight, maybe with the window. Stores what is typed.
    pub fn leave_open_editor(&self) {
        self.leave_editor(Leave::Away);
        self.drafts.save();
    }

    /// Takes the entry away without storing anything.
    pub fn close_editor(&self) {
        let Some(editing) = self.editing.take() else { return };
        let had_focus = self.has_focus();
        if had_focus {
            // Before the entry is gone, or the focus would jump to another widget.
            self.grid.grab_focus();
        }
        drop(editing);
        self.grid.set_editor(None);
        self.grid.refresh(false);
    }

    /// The lines changed. The entry goes where its row went, or stays if the row is gone.
    pub fn follow_editor(&self, lines: &Lines) {
        let Some(editing) = self.editing.borrow().clone() else { return };
        if let What::Value { task, .. } = &editing.what
            && let Some(task) = self.cx.data.task(*task)
        {
            editing.task.replace(Some(task));
        }
        let line = lines.find(&editing.key).unwrap_or(self.cursor_line.get());
        self.grid.set_editor(Some((editing.editor.widget(), line, editing.column)));
    }

    /// Where a text is kept that is typed into the row of this group.
    pub fn slot(&self, group: Option<&Key>) -> Option<Slot> {
        let by = self.cx.options.get().group;
        Some(Slot::new(self.scope_folder()?, by, group))
    }

    /// Looks up what was typed in this folder before the last start, and shows it.
    pub fn read_drafts(&self) {
        let Some(folder) = self.scope_folder().filter(|_| !self.is_my_work()) else { return };
        let (weak, drafts) = (self.this.clone(), self.drafts.clone());
        glib::spawn_future_local(async move {
            let read = drafts.read(folder).await;
            let Some(this) = weak.upgrade().filter(|this| this.scope_folder() == Some(folder))
            else {
                return;
            };
            // If not, it is tried again before anything is written over it.
            if read.is_err() {
                return;
            }
            this.grid.refresh(false);
            // Somebody was quick to open the row, but has not typed yet.
            let editing = this.editing.borrow().clone();
            if let Some(editing) = editing
                && let What::NewTask(_, slot) = &editing.what
                && editing.editor.text().is_empty()
                && let Some(text) = drafts.get(slot)
            {
                editing.editor.set_text(&text);
                editing.editor.focus(false);
            }
        });
    }

    /// Says next to the text that it is not safe yet.
    pub fn draft_trouble(&self, problem: &str) {
        let editing = self.editing.borrow().clone();
        if let Some(editing) = editing
            && matches!(editing.what, What::NewTask(..))
        {
            editing.editor.complain(problem);
        }
    }

    fn leave_editor(&self, leave: Leave) {
        let Some(editing) = self.editing.borrow().clone() else { return };
        if editing.busy.get() {
            return;
        }
        match (&editing.what, leave) {
            (What::NewTask(_, slot), Leave::Cancel) => {
                self.drafts.set(slot, "");
                self.close_editor();
            }
            (What::Value { .. }, Leave::Cancel) => self.close_editor(),
            // Not created without Enter, but not lost either.
            (What::NewTask(_, slot), Leave::Away | Leave::Next(_)) => {
                self.drafts.set(slot, &editing.editor.text());
                self.close_editor();
            }
            (What::NewTask(group, _), Leave::Done) => self.create(&editing, group.clone()),
            (What::Value { task, typed, before }, _) => {
                self.store(&editing, (*task, *typed, before), leave);
            }
        }
    }

    fn store(
        &self,
        editing: &Rc<Editing>,
        (id, typed, before): (TaskId, Typed, &str),
        leave: Leave,
    ) {
        let text = editing.editor.text();
        // Untouched text must not undo what a colleague changed in the meantime.
        if text == before {
            self.finish(leave);
            return;
        }
        let Some(task) = self.cx.data.task(id) else {
            editing.editor.complain("This task no longer exists here.");
            return;
        };
        let change = match typed.change(&text, &task, &self.cx.data.catalog()) {
            Ok(change) => change,
            Err(problem) => {
                editing.editor.complain(&problem);
                return;
            }
        };
        let Some(change) = change else {
            self.finish(leave);
            return;
        };
        let then = move |this: &Rc<Self>, _: &Rc<Editing>| this.finish(leave);
        self.submit_typed(editing, change.done, change.batch, then);
    }

    fn finish(&self, leave: Leave) {
        self.close_editor();
        if let Leave::Next(step) = leave {
            let last = self.grid.layout().places.len().saturating_sub(1);
            self.set_column(self.column.get().saturating_add_signed(step as isize).min(last));
        }
    }

    fn create(&self, editing: &Rc<Editing>, group: Option<Key>) {
        let title = editing.editor.text().trim().to_owned();
        if title.is_empty() {
            self.close_editor();
            return;
        }
        let folder = match self.cx.data.scope() {
            Some(Scope::Folder(id)) => Some(id),
            _ => None,
        };
        let today = self.cx.data.clock().today();
        let mut task = new_task(&title, folder, group.as_ref(), today);
        task.place = self.place_for_new(editing).map(|above| (above, Side::Below));
        let done = format!("Added “{title}”");
        let batch = EditBatch { label: done.clone(), edits: vec![Edit::CreateTask(task)] };
        self.submit_typed(editing, done, batch, |this, editing| {
            // Ready for the next one.
            editing.editor.set_text("");
            this.grid.reveal(this.cursor_line.get());
        });
    }

    /// The task to put a new one below. Wrike puts new tasks first in the manual order, but it
    /// should stay where it was typed.
    fn place_for_new(&self, editing: &Editing) -> Option<TaskId> {
        if self.cx.options.get().sort != Sort::Manual {
            return None;
        }
        let lines = self.grid.lines();
        // The one before may not be listed yet.
        let unlisted = editing.created.get().filter(|id| lines.line_of(*id).is_none());
        unlisted.or_else(|| lines.last_above(lines.find(&editing.key)?))
    }

    /// Stores what was typed. The entry keeps it until it is safe on disk.
    fn submit_typed(
        &self,
        editing: &Rc<Editing>,
        done: String,
        batch: EditBatch,
        then: impl Fn(&Rc<Self>, &Rc<Editing>) + 'static,
    ) {
        editing.busy.set(true);
        editing.editor.set_busy(true);
        let (weak, editing) = (self.this.clone(), editing.clone());
        let (drafts, text) = (self.drafts.clone(), editing.editor.text());
        let stored = self.cx.edits.submit_and_wait(done, batch);
        glib::spawn_future_local(async move {
            let stored = stored.await;
            if let Some(id) = stored.as_ref().and_then(|created| created.tasks.first()) {
                editing.created.set(Some(*id));
            }
            if let What::NewTask(_, slot) = &editing.what
                && stored.is_some()
                && drafts.get(slot).as_ref() == Some(&text)
            {
                // Also if the entry is gone by now, or the text would come back.
                drafts.set(slot, "");
                drafts.save();
            }
            editing.busy.set(false);
            editing.editor.set_busy(false);
            let Some(this) = weak.upgrade() else { return };
            let is_open =
                this.editing.borrow().as_ref().is_some_and(|open| Rc::ptr_eq(open, &editing));
            if stored.is_some() && is_open {
                then(&this, &editing);
            }
        });
    }
}
