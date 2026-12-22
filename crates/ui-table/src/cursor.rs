//! The cursor and the selection, by keyboard and by pointer.

use gtk::gdk::{self, Key, ModifierType};
use gtk::glib;
use gtk::prelude::*;
use model::TaskId;

use crate::grid::Press;
use crate::lines::{Line, Lines};
use crate::row::{Focus, Zone};
use crate::view::TableView;

/// What happens to the selection when the cursor moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// The selection follows the cursor, unless the user picked tasks one by one.
    Go,
    /// Selects everything on the way.
    Extend,
    /// Selects only the line of the cursor.
    Only,
}

impl TableView {
    pub fn connect_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        let weak = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let handled = weak.upgrade().is_some_and(|this| this.key(key, state));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        self.grid.add_controller(keys);
    }

    /// Keys that move. Everything that does something is a command instead.
    fn key(&self, key: Key, state: ModifierType) -> bool {
        // A key in the entry on top of a cell is not for the table.
        if !self.grid.has_focus() {
            return false;
        }
        let control = state.contains(ModifierType::CONTROL_MASK);
        let shift = state.contains(ModifierType::SHIFT_MASK);
        if state.contains(ModifierType::ALT_MASK) {
            return false;
        }
        let lines = self.grid.lines();
        let Some(last) = lines.len().checked_sub(1) else { return false };
        let at = self.cursor_line.get();
        let how = if shift { Move::Extend } else { Move::Go };
        let page = {
            let height = self.grid.page() - self.grid.heights().heading;
            usize::try_from(height / self.grid.heights().row.max(1)).unwrap_or(1).max(1)
        };
        match key {
            Key::Down | Key::KP_Down | Key::j | Key::J if !control => {
                self.move_to((at + 1).min(last), how);
            }
            Key::Up | Key::KP_Up | Key::k | Key::K if !control => {
                self.move_to(at.saturating_sub(1), how);
            }
            Key::Page_Down | Key::KP_Page_Down => self.move_to((at + page).min(last), how),
            Key::Page_Up | Key::KP_Page_Up => self.move_to(at.saturating_sub(page), how),
            Key::Home | Key::KP_Home => self.move_to(0, how),
            Key::End | Key::KP_End => self.move_to(last, how),
            Key::Left | Key::KP_Left if !control && !shift => self.go_left(&lines, at),
            Key::Right | Key::KP_Right if !control && !shift => self.go_right(&lines, at),
            Key::space if !shift => self.toggle_picked(),
            // Not among the keys of the command, or menus would show this one.
            Key::KP_Enter => self.open(),
            Key::Menu => self.menu_at_cursor(),
            Key::F10 if shift => self.menu_at_cursor(),
            _ => return false,
        }
        self.grid.set_by_key(true);
        true
    }

    fn go_left(&self, lines: &Lines, at: usize) {
        if self.column.get() > 0 {
            self.set_column(self.column.get() - 1);
        } else if self.is_unfolded(lines, at) == Some(true) {
            self.set_unfolded(at, false);
        } else if let Some(parent) = lines.parent_line(at) {
            self.move_to(parent, Move::Go);
        } else if let Some(heading) = lines.heading_above(at).filter(|heading| *heading != at) {
            self.move_to(heading, Move::Go);
        }
    }

    fn go_right(&self, lines: &Lines, at: usize) {
        if self.column.get() == 0 && self.is_unfolded(lines, at) == Some(false) {
            self.set_unfolded(at, true);
        } else if lines.task(at).is_some() {
            let last = self.grid.layout().places.len().saturating_sub(1);
            self.set_column((self.column.get() + 1).min(last));
        }
    }

    pub fn set_column(&self, column: usize) {
        self.column.set(column);
        self.grid.reveal_column(column);
        self.grid.reveal(self.cursor_line.get());
        self.show_cursor();
    }

    /// Whether what is below a line is shown. `None` if there is nothing.
    fn is_unfolded(&self, lines: &Lines, line: usize) -> Option<bool> {
        match lines.get(line)? {
            Line::Heading(at) => Some(self.is_open(&lines.table.sections.get(at)?.label.key)),
            Line::Task(at, id) => {
                let folded = self.folds.borrow().tasks.contains(&id);
                lines.table.has_children(at).then_some(!folded)
            }
            Line::Add(_) => None,
        }
    }

    pub fn set_unfolded(&self, line: usize, open: bool) {
        let lines = self.grid.lines();
        {
            let mut folds = self.folds.borrow_mut();
            match lines.get(line) {
                Some(Line::Heading(at)) => {
                    let Some(section) = lines.table.sections.get(at) else { return };
                    let key = section.label.key.clone();
                    if open { folds.sections.remove(&key) } else { folds.sections.insert(key) }
                }
                Some(Line::Task(_, id)) => {
                    if open {
                        folds.tasks.remove(&id)
                    } else {
                        folds.tasks.insert(id)
                    }
                }
                _ => return,
            };
        }
        self.rebuild();
        // A heading that was pinned to the top stays where it was clicked.
        self.grid.reveal(line);
    }

    pub fn toggle_fold(&self, line: usize) {
        if let Some(open) = self.is_unfolded(&self.grid.lines(), line) {
            self.set_unfolded(line, !open);
        }
    }

    pub fn fold_all(&self, open: bool) {
        let lines = self.grid.lines();
        {
            let mut folds = self.folds.borrow_mut();
            let before = std::mem::take(&mut folds.tasks);
            folds.sections.clear();
            if !open {
                let set = self.cx.data.tasks();
                let parents =
                    (0..lines.table.rows.len()).filter(|at| lines.table.has_children(*at));
                let parents =
                    parents.filter_map(|at| set.tasks.get(lines.table.rows.get(at)?.task));
                folds.tasks.extend(parents.map(|task| task.id));
                // First the subtasks, and with the second press the groups.
                if folds.tasks.is_subset(&before) {
                    let keys = lines.table.sections.iter().map(|s| s.label.key.clone());
                    folds.sections.extend(keys);
                }
            }
        }
        self.rebuild();
        self.grid.reveal(self.cursor_line.get());
    }

    /// Puts the cursor on a line and leaves the selection alone.
    pub fn set_cursor(&self, line: usize) {
        let lines = self.grid.lines();
        self.cursor.replace(lines.key(line));
        self.cursor_line.set(line);
        self.show_cursor();
    }

    pub fn show_cursor(&self) {
        let lines = self.grid.lines();
        let line = self.cursor_line.get();
        let cursor = self.cursor.borrow().is_some().then(|| match lines.get(line) {
            Some(Line::Task(..)) => (line, Focus::Cell(self.column.get())),
            _ => (line, Focus::Line),
        });
        self.grid.set_cursor_line(cursor);
    }

    /// The keyboard came in, and there has to be something it is on.
    pub fn focus_first(&self) {
        let lines = self.grid.lines();
        let first = self.grid.visible().find(|line| lines.task(*line).is_some());
        let Some(line) = first.or_else(|| (lines.len() > 0).then_some(0)) else { return };
        self.set_cursor(line);
        if self.cx.selection.cursor().is_none() {
            self.select(self.cx.selection.ids(), lines.task(line));
        }
    }

    pub fn select(&self, ids: Vec<TaskId>, cursor: Option<TaskId>) {
        self.selecting.set(true);
        self.cx.selection.set(ids, cursor);
        self.selecting.set(false);
    }

    pub fn move_to(&self, line: usize, how: Move) {
        let lines = self.grid.lines();
        let task = lines.task(line);
        if how == Move::Extend {
            let from = {
                let mut from = self.range_from.borrow_mut();
                if from.is_none() {
                    from.clone_from(&self.cursor.borrow());
                }
                from.as_ref().and_then(|key| lines.find(key)).unwrap_or(line)
            };
            let range = from.min(line)..from.max(line) + 1;
            self.set_cursor(line);
            self.picked.set(true);
            self.select(lines.tasks(range), task);
        } else {
            self.range_from.replace(None);
            self.set_cursor(line);
            if how == Move::Only {
                self.picked.set(false);
            }
            if self.picked.get() && !self.cx.selection.is_empty() {
                self.select(self.cx.selection.ids(), task);
            } else {
                self.picked.set(false);
                self.select(task.into_iter().collect(), task);
            }
        }
        self.grid.reveal(line);
        self.show_bulk();
    }

    /// Picks the task of the cursor, or takes it out again.
    pub fn toggle_picked(&self) {
        let lines = self.grid.lines();
        let line = self.cursor_line.get();
        match lines.task(line) {
            Some(id) => self.pick_line(line, id),
            None => self.toggle_fold(line),
        }
    }

    fn pick_line(&self, line: usize, id: TaskId) {
        // A task that is selected only because the cursor is on it does not count as picked yet.
        let mut ids = if self.picked.get() { self.cx.selection.ids() } else { Vec::new() };
        match ids.iter().position(|other| *other == id) {
            Some(at) => {
                ids.remove(at);
            }
            None => ids.push(id),
        }
        self.picked.set(true);
        self.set_cursor(line);
        self.range_from.replace(self.cursor.borrow().clone());
        self.select(ids, Some(id));
        self.show_bulk();
    }

    pub fn select_all(&self) {
        let lines = self.grid.lines();
        self.picked.set(true);
        self.select(lines.tasks(0..lines.len()), self.cursor_task());
        self.show_bulk();
    }

    pub fn clear_picked(&self) {
        self.picked.set(false);
        self.range_from.replace(None);
        self.select(Vec::new(), self.cursor_task());
        self.show_bulk();
    }

    pub fn press(&self, press: Press) {
        let was_here = press.line == Some(self.cursor_line.get()) && self.cursor.borrow().is_some();
        // First, because an entry that loses the focus may change the lines.
        self.grid.grab_focus();
        self.grid.set_by_key(false);
        let Some(line) = press.line else {
            if press.button == gdk::BUTTON_PRIMARY {
                self.clear_picked();
            }
            return;
        };
        let lines = self.grid.lines();
        let Some(id) = lines.task(line) else {
            if press.button == gdk::BUTTON_PRIMARY {
                self.move_to(line, Move::Go);
                match lines.get(line) {
                    Some(Line::Heading(_)) => self.toggle_fold(line),
                    Some(Line::Add(_)) => self.start_adding(line),
                    _ => {}
                }
            }
            return;
        };
        if press.button == gdk::BUTTON_SECONDARY {
            if let Zone::Cell(column) = press.zone {
                self.column.set(column);
            }
            // The menu is about the selection if the click was on it.
            if self.cx.selection.contains(id) {
                self.set_cursor(line);
                self.select(self.cx.selection.ids(), Some(id));
            } else {
                self.move_to(line, Move::Only);
            }
            self.row_menu(gdk::Rectangle::new(press.x, press.y, 1, 1));
            return;
        }
        if press.button != gdk::BUTTON_PRIMARY {
            return;
        }
        let control = press.state.contains(ModifierType::CONTROL_MASK);
        let shift = press.state.contains(ModifierType::SHIFT_MASK);
        match press.zone {
            _ if shift => self.move_to(line, Move::Extend),
            _ if control => self.pick_line(line, id),
            Zone::Box if self.is_my_work() => self.complete(vec![id]),
            Zone::Box => self.pick_line(line, id),
            Zone::Arrow => self.toggle_fold(line),
            Zone::Blank => self.move_to(line, Move::Only),
            Zone::Cell(column) => {
                self.column.set(column);
                // The first click selects. The next one, on the value, changes it.
                // Until then the cursor is on the first line without having been put there.
                if was_here && column > 0 && self.cx.selection.contains(id) {
                    let of_many = self.picked.get() && self.cx.selection.contains(id);
                    if !of_many {
                        self.move_to(line, Move::Only);
                    }
                    self.edit_cell(line, column);
                } else {
                    self.move_to(line, Move::Only);
                    if press.count == 2 && column == 0 {
                        self.cx.navigate.open_task(id);
                    }
                }
            }
        }
    }
}
