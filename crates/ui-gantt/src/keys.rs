//! The keyboard, and the commands of this view.

use gtk::prelude::*;
use gtk::{gdk, glib};
use timeline::{Item, Zoom};
use ui_kit::{Command, CommandGroup};

use crate::canvas::Layer;
use crate::edit::Kind;
use crate::view::Gantt;

const SHIFT: gdk::ModifierType = gdk::ModifierType::SHIFT_MASK;
const CONTROL: gdk::ModifierType = gdk::ModifierType::CONTROL_MASK;
const NONE: gdk::ModifierType = gdk::ModifierType::empty();

/// One press of the zoom keys.
const ZOOM: f64 = 1.5;

impl Gantt {
    pub fn build_commands(&self) -> Vec<Command> {
        use CommandGroup::{Tasks, Timeline, View};
        let weak = self.this.clone();
        let has_task =
            move || weak.upgrade().is_some_and(|this| this.context.selection.cursor().is_some());
        let weak = self.this.clone();
        let has_row = move || {
            weak.upgrade().is_some_and(|this| {
                this.cursor_row().is_some() || this.context.selection.cursor().is_some()
            })
        };
        let weak = self.this.clone();
        let can_move = move || weak.upgrade().is_some_and(|this| this.movers(Kind::Move).is_some());
        let weak = self.this.clone();
        let can_complete = move || weak.upgrade().is_some_and(|this| this.can_complete());
        let mut all = vec![
            Command::new("go-to-today", "Go to today", Timeline, self.call(Self::go_to_today))
                .keys(&["t"]),
            Command::new(
                "go-to-bar",
                "Go to the selected bar",
                Timeline,
                self.call(Self::go_to_bar),
            )
            .keys(&["g"])
            .also("scroll show")
            .when(has_row),
            Command::new(
                "move-later",
                "Move one working day later",
                Timeline,
                self.call(|this| this.nudge_by(Kind::Move, 1)),
            )
            .keys(&["<Control>Right"])
            .also("reschedule")
            .when(can_move.clone()),
            Command::new(
                "move-earlier",
                "Move one working day earlier",
                Timeline,
                self.call(|this| this.nudge_by(Kind::Move, -1)),
            )
            .keys(&["<Control>Left"])
            .also("reschedule")
            .when(can_move.clone()),
            Command::new(
                "due-later",
                "Make due one working day later",
                Timeline,
                self.call(|this| this.nudge_by(Kind::Due, 1)),
            )
            .keys(&["<Shift><Control>Right"])
            .also("longer resize extend")
            .when(has_task.clone()),
            Command::new(
                "due-earlier",
                "Make due one working day earlier",
                Timeline,
                self.call(|this| this.nudge_by(Kind::Due, -1)),
            )
            .keys(&["<Shift><Control>Left"])
            .also("shorter resize")
            .when(has_task.clone()),
            Command::new(
                "move-chain",
                "Move with everything linked to it…",
                Timeline,
                self.call(|this| this.ask_days(Kind::Chain)),
            )
            .keys(&["<Shift>m"])
            .also("chain dependents shift days")
            .when(can_move.clone()),
            Command::new(
                "link-to",
                "Link to a task that waits for this one…",
                Timeline,
                self.call(|this| this.ask_link(timeline::End::Finish)),
            )
            .keys(&["r"])
            .also("dependency successor relation")
            .when(has_task.clone()),
            Command::new(
                "link-from",
                "Link to a task that this one waits for…",
                Timeline,
                self.call(|this| this.ask_link(timeline::End::Start)),
            )
            .keys(&["<Shift>r"])
            .also("dependency predecessor relation blocked")
            .when(has_task.clone()),
            Command::new(
                "edit-links",
                "Change or remove a link…",
                Timeline,
                self.call(Self::ask_links),
            )
            .keys(&["<Control>l"])
            .also("dependency unlink lag type")
            .when(has_task.clone()),
            Command::new(
                "toggle-critical-path",
                "Show or hide the critical path",
                Timeline,
                self.call(Self::toggle_critical),
            )
            .keys(&["<Shift>c"])
            .also("slack float"),
            Command::new("zoom-in", "Zoom in", Timeline, self.call(|this| this.zoom_step(ZOOM)))
                .keys(&["<Control>plus", "<Control>equal", "<Control>KP_Add"]),
            Command::new(
                "zoom-out",
                "Zoom out",
                Timeline,
                self.call(|this| this.zoom_step(1.0 / ZOOM)),
            )
            .keys(&["<Control>minus", "<Control>KP_Subtract"]),
            Command::new("zoom-fit", "Fit the whole plan", Timeline, self.call(Self::fit))
                .keys(&["<Control>0", "<Control>KP_0"])
                .also("zoom all"),
        ];
        for zoom in Zoom::ALL {
            let id = match zoom {
                Zoom::Days => "zoom-days",
                Zoom::Weeks => "zoom-weeks",
                Zoom::Months => "zoom-months",
                Zoom::Quarters => "zoom-quarters",
                Zoom::Years => "zoom-years",
            };
            let title = format!("Zoom to {}", zoom.name().to_lowercase());
            let run = self.call(move |this| this.zoom_to(zoom.pixels_per_day()));
            all.push(Command::new(id, title, Timeline, run));
        }
        all.extend([
            Command::new(
                "expand-all",
                "Expand all rows",
                View,
                self.call(|this| this.fold_all(false)),
            )
            .keys(&["plus", "equal", "KP_Add"])
            .also("open unfold subtasks"),
            Command::new(
                "collapse-all",
                "Collapse all rows",
                View,
                self.call(|this| this.fold_all(true)),
            )
            .keys(&["minus", "KP_Subtract"])
            .also("close fold subtasks"),
            Command::new(
                "widen-list",
                "Make the task list wider",
                View,
                self.call(|this| this.widen(40.0)),
            )
            .keys(&["<Control>greater"])
            .also("split column"),
            Command::new(
                "narrow-list",
                "Make the task list narrower",
                View,
                self.call(|this| this.widen(-40.0)),
            )
            .keys(&["<Control>less"])
            .also("split column"),
            // From here on with the names and keys that they have in the table and on the board.
            Command::new("open-task", "Open the task", Tasks, self.call(Self::open_task))
                .keys(&["Return"])
                .when(has_task.clone()),
            Command::new("complete", "Complete", Tasks, self.call(Self::complete_tasks))
                .keys(&["<Control>Return"])
                .also("done finish check")
                .when(can_complete),
            Command::new(
                "move-dates",
                "Move the dates",
                Tasks,
                self.call(|this| this.ask_days(Kind::Move)),
            )
            .keys(&["<Shift>d"])
            .also("shift reschedule postpone delay")
            .when(can_move),
            Command::new("copy-tasks", "Copy", Tasks, self.call(|this| this.copy(false)))
                .keys(&["<Control>c"])
                .also("clipboard text")
                .when(has_task.clone()),
            Command::new("copy-links", "Copy as links", Tasks, self.call(|this| this.copy(true)))
                .keys(&["<Shift><Control>l"])
                .also("clipboard url")
                .when(has_task.clone()),
            Command::new("select-all", "Select all tasks", Tasks, self.call(Self::select_all))
                .keys(&["<Control>a"]),
            Command::new(
                "delete-tasks",
                "Move to the recycle bin",
                Tasks,
                self.call(Self::delete_tasks),
            )
            .keys(&["Delete"])
            .also("delete remove trash")
            .when(has_task),
        ]);
        all
    }

    pub fn connect_keys(&self) {
        // In front of the scrolled window, which would take Ctrl with the arrows for itself.
        let keys = gtk::EventControllerKey::new();
        let weak = self.this.clone();
        keys.connect_key_pressed(move |_, key, _, state| {
            let handled = weak.upgrade().is_some_and(|this| this.key(key, state));
            if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
        });
        let weak = self.this.clone();
        keys.connect_key_released(move |_, key, _, _| {
            // Letting go of Ctrl ends the move.
            let ends = matches!(key, gdk::Key::Control_L | gdk::Key::Control_R);
            let this = weak.upgrade().filter(|this| ends && this.nudge_waits());
            if let Some(this) = this {
                this.finish_nudge();
            }
        });
        let weak = self.this.clone();
        keys.connect_modifiers(move |_, state| {
            // Shift takes the whole chain along, also when it is pressed during a drag.
            if let Some(this) = weak.upgrade() {
                this.shift_changed(state.contains(SHIFT));
            }
            glib::Propagation::Proceed
        });
        self.canvas.add_controller(keys);
    }

    pub fn key(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let state = state & gtk::accelerator_get_default_mod_mask();
        if self.navigate(key, state) {
            // Escape also ends a drag, and then the pointer is still what the user works with.
            if key != gdk::Key::Escape {
                self.show_focus();
            }
            return true;
        }
        let Some(commands) = self.commands.get() else { return false };
        let command = commands.iter().find(|c| c.keys.iter().any(|keys| matches(keys, key, state)));
        let Some(command) = command.filter(|command| command.is_enabled()) else { return false };
        command.run();
        self.show_focus();
        true
    }

    /// GTK shows the focus only when it moves between widgets, not within one.
    fn show_focus(&self) {
        self.by_key.set(true);
        self.canvas.redraw(&[Layer::Front]);
    }

    /// Keys that every list has.
    fn navigate(&self, key: gdk::Key, state: gdk::ModifierType) -> bool {
        use gdk::Key;
        if key == Key::Escape {
            // With any modifier: Shift is held to drag a chain, and Ctrl to move by keys.
            return self.cancel_drag() || self.cancel_nudge() || self.forget_link();
        }
        // Caps Lock changes the letters.
        let key = key.to_lower();
        let page = {
            let chart = self.chart.borrow();
            ((chart.frame.view().1 / chart.metrics.row_height) as isize - 1).max(1)
        };
        let step = match key {
            Key::Up | Key::KP_Up | Key::k => Some(-1),
            Key::Down | Key::KP_Down | Key::j => Some(1),
            Key::Page_Up | Key::KP_Page_Up => Some(-page),
            Key::Page_Down | Key::KP_Page_Down => Some(page),
            Key::Home | Key::KP_Home => Some(isize::MIN / 2),
            Key::End | Key::KP_End => Some(isize::MAX / 2),
            _ => None,
        };
        if matches!((key, state), (Key::Menu, NONE) | (Key::F10, SHIFT)) {
            self.menu_at_cursor();
            return true;
        }
        match (step, state) {
            (Some(step), NONE | SHIFT) => {
                self.finish_nudge();
                self.step(step, state);
                return true;
            }
            (_, NONE) => {}
            _ => return false,
        }
        match key {
            Key::Left | Key::KP_Left => self.close_or_leave(),
            Key::Right | Key::KP_Right => self.open_or_enter(),
            Key::Return | Key::KP_Enter => self.open_cursor(),
            Key::x | Key::space => self.toggle_cursor(),
            Key::Delete if self.marks.borrow().link.is_some() => self.remove_marked_link(),
            _ => return false,
        }
        true
    }

    pub fn cursor_row(&self) -> Option<usize> {
        let cursor = self.marks.borrow().cursor?;
        self.chart.borrow().rows.position(cursor)
    }

    fn step(&self, by: isize, state: gdk::ModifierType) {
        let rows = self.chart.borrow().rows.len() as isize;
        if rows == 0 {
            return;
        }
        let to = match self.cursor_row() {
            Some(row) => (row as isize).saturating_add(by).clamp(0, rows - 1),
            // From nothing, start with what is on screen.
            None if by.abs() == 1 => self.chart.borrow().scene().rows.start as isize,
            None => by.clamp(0, rows - 1),
        };
        self.go_to_row(to as usize, state);
    }

    fn go_to_row(&self, row: usize, state: gdk::ModifierType) {
        // Also what tells a screen reader about the row.
        self.select_row(row, state);
        self.chart.borrow_mut().reveal_row(row);
        self.place(None);
    }

    /// Left closes a row, or goes to the one that contains it.
    fn close_or_leave(&self) {
        let Some(at) = self.cursor_row() else { return };
        let (open, parent) = {
            let chart = self.chart.borrow();
            let rows = chart.rows.as_slice();
            let depth = rows[at].depth;
            let parent = rows[..at].iter().rposition(|row| row.depth < depth);
            (rows[at].expandable && !rows[at].collapsed, parent)
        };
        if open {
            self.fold(at, true);
        } else if let Some(parent) = parent {
            self.go_to_row(parent, NONE);
        }
    }

    /// Right opens a row, or goes to the first one in it.
    fn open_or_enter(&self) {
        let Some(at) = self.cursor_row() else { return };
        let row = self.chart.borrow().row(at).copied();
        match row {
            Some(row) if row.collapsed => {
                self.fold(at, false);
            }
            Some(row) if row.expandable => self.go_to_row(at + 1, NONE),
            _ => {}
        }
    }

    fn open_task(&self) {
        if let Some(task) = self.context.selection.cursor() {
            self.context.navigate.open_task(task);
        }
    }

    fn open_cursor(&self) {
        let Some(at) = self.cursor_row() else { return };
        let item = self.chart.borrow().row(at).map(|row| row.item);
        self.open_item(item);
    }

    pub fn open_item(&self, item: Option<Item>) {
        match item {
            Some(Item::Task(task)) => self.context.navigate.open_task(task),
            Some(Item::Folder(id)) => {
                self.context.navigate.open_scope(model::Scope::Folder(id), None);
            }
            None => {}
        }
    }

    fn toggle_cursor(&self) {
        if let Some(at) = self.cursor_row() {
            self.select_row(at, CONTROL);
        }
    }

    fn select_all(&self) {
        let ids: Vec<_> = {
            let chart = self.chart.borrow();
            let mut ids: Vec<_> = chart.rows.as_slice().iter().filter_map(|r| r.task()).collect();
            let mut seen = std::collections::HashSet::new();
            ids.retain(|id| seen.insert(*id));
            ids
        };
        self.say(&format!("{} selected", ui_kit::format::count(ids.len(), "task")));
        let cursor = self.context.selection.cursor().or(ids.first().copied());
        self.choose(ids, cursor);
    }

    fn widen(&self, by: f64) {
        let split = self.chart.borrow().frame.split;
        self.set_split(split + by);
    }

    fn forget_link(&self) -> bool {
        let had = self.marks.borrow_mut().link.take().is_some();
        if had {
            self.canvas.redraw(&[Layer::Front]);
        }
        had
    }
}

/// Whether a key press is this accelerator. Shift does not count for signs such as `+`, because
/// it depends on the keyboard layout whether they need it.
fn matches(accelerator: &str, key: gdk::Key, state: gdk::ModifierType) -> bool {
    let Some((wanted, modifiers)) = gtk::accelerator_parse(accelerator) else { return false };
    let sign = key.to_unicode().is_some_and(|c| !c.is_alphanumeric() && !c.is_whitespace());
    let state = if sign { state - SHIFT } else { state };
    key.to_lower() == wanted.to_lower() && state == modifiers
}
