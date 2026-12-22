//! What can be done to the selected tasks besides moving them, and the menu that offers it.

use std::rc::Rc;
use std::slice;

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::{Task, TaskId};
use ui_kit::change::{self, shift_picker, submit};
use ui_kit::copy::{self, Copied};
use ui_kit::{Command, CommandGroup, focus_after, format, task_menu};

use crate::view::Calendar;

/// What is copied of a task. The calendar has no columns that could be chosen.
const COPIED: [&str; 5] = ["Title", "Status", "Assignees", "Start date", "Due date"];

/// The commands behind the entries of [`task_menu`], with the names and keys of the table.
pub fn commands(this: &Rc<Calendar>) -> Vec<Command> {
    let command = |id, title: &str, keys: &[&'static str], also, run: fn(&Rc<Calendar>)| {
        let (run, weak) = (this.call(run), Rc::downgrade(this));
        Command::new(id, title, CommandGroup::Tasks, move || run(&()))
            .keys(keys)
            .also(also)
            .when(move || weak.upgrade().is_some_and(|this| this.any_subject(|_| true)))
    };
    // Like in the table, these are only possible if they would change one of the tasks.
    let weak = Rc::downgrade(this);
    let can_complete = move || {
        weak.upgrade().is_some_and(|this| {
            let catalog = this.context.data.catalog();
            this.any_subject(|task| change::complete(slice::from_ref(task), &catalog).is_some())
        })
    };
    let weak = Rc::downgrade(this);
    let can_move = move || {
        weak.upgrade().is_some_and(|this| this.any_subject(|task| task.schedule.due().is_some()))
    };
    vec![
        command("open-task", "Open the task", &["Return"], "", |this| {
            if let Some(task) = this.context.selection.cursor() {
                this.context.navigate.open_task(task);
            }
        }),
        command("complete", "Complete", &["<Control>Return"], "done finish check", |this| {
            let catalog = this.context.data.catalog();
            submit(&this.context.edits, change::complete(&this.subjects(), &catalog));
        })
        .when(can_complete),
        command(
            "move-dates",
            "Move the dates",
            &["<Shift>d"],
            "shift reschedule postpone delay",
            |this| this.pop(&shift_picker(this.subjects(), &this.context), this.at_cursor()),
        )
        .when(can_move),
        command("copy-tasks", "Copy", &["<Control>c"], "clipboard text", |this| this.copy(false)),
        command("copy-links", "Copy as links", &["<Shift><Control>l"], "clipboard url", |this| {
            this.copy(true);
        }),
        command(
            "delete-tasks",
            "Move to the recycle bin",
            &["Delete"],
            "delete remove trash",
            |this| submit(&this.context.edits, change::delete(&this.subjects())),
        ),
    ]
}

impl Calendar {
    /// Opens the menu by a right click and by the keys for menus, on the grid and on the list.
    pub fn connect_menu(self: &Rc<Self>) {
        let list = self.side.list();
        for widget in [self.canvas.upcast_ref::<gtk::Widget>(), list.upcast_ref()] {
            let click = gtk::GestureClick::builder()
                .button(gdk::BUTTON_SECONDARY)
                // Before the rows of the list, which would take it for themselves.
                .propagation_phase(gtk::PropagationPhase::Capture)
                .build();
            let weak = Rc::downgrade(self);
            click.connect_pressed(move |gesture, _, x, y| {
                let Some((this, near)) = weak.upgrade().zip(gesture.widget()) else { return };
                gesture.set_state(gtk::EventSequenceState::Claimed);
                this.menu_at(&near, x, y);
            });
            widget.add_controller(click);

            let keys = gtk::EventControllerKey::new();
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, key, _, state| {
                let state = state & gtk::accelerator_get_default_mod_mask();
                let wanted = match key {
                    gdk::Key::Menu => state.is_empty(),
                    gdk::Key::F10 => state == gdk::ModifierType::SHIFT_MASK,
                    _ => false,
                };
                let Some(this) = weak.upgrade().filter(|_| wanted) else {
                    return glib::Propagation::Proceed;
                };
                this.menu_at_cursor();
                glib::Propagation::Stop
            });
            widget.add_controller(keys);
        }
    }

    /// The tasks a command changes: the selected ones, or else the one under the cursor.
    fn subjects(&self) -> Vec<Task> {
        let ids = self.subject_ids().into_iter();
        ids.filter_map(|id| self.context.data.task(id)).collect()
    }

    /// Stops at the first one, because it is asked often and thousands can be selected.
    fn any_subject(&self, is_so: impl Fn(&Task) -> bool) -> bool {
        let mut ids = self.subject_ids().into_iter();
        ids.any(|id| self.context.data.task(id).is_some_and(|task| is_so(&task)))
    }

    fn subject_ids(&self) -> Vec<TaskId> {
        let selection = &self.context.selection;
        let mut ids = selection.ids();
        if ids.is_empty() {
            ids.extend(selection.cursor());
        }
        ids
    }

    /// The menu for the task at a point, with that task selected unless it is already.
    fn menu_at(&self, near: &gtk::Widget, x: f64, y: f64) {
        let on_grid = *near == *self.canvas.upcast_ref::<gtk::Widget>();
        let task = if on_grid { self.canvas.point_at((x, y)) } else { self.side.pick(x, y) };
        let Some(task) = task else { return };
        if !self.context.selection.contains(task) {
            self.context.selection.select_only(task);
        }
        let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
        self.pop(&task_menu(&[]), Some((near.clone(), at)));
    }

    fn menu_at_cursor(&self) {
        // Without a task there is nothing that the menu could be about.
        if let Some(at) = self.at_cursor() {
            self.pop(&task_menu(&[]), Some(at));
        }
    }

    /// Where the task under the cursor is. Scrolls there if it is on the grid.
    fn at_cursor(&self) -> Option<(gtk::Widget, gdk::Rectangle)> {
        let task = self.context.selection.cursor()?;
        if let Some(day) = self.canvas.day_of(task) {
            self.canvas.reveal(day);
        }
        self.place_of(task)
    }

    pub fn place_of(&self, task: TaskId) -> Option<(gtk::Widget, gdk::Rectangle)> {
        match self.canvas.anchor(task) {
            Some(at) => Some((self.canvas.clone().upcast(), at)),
            None => self.side.anchor(task),
        }
    }

    /// Opens a popover at a place inside a widget, or in the middle, and gives the keyboard back
    /// when it closes.
    fn pop(&self, popover: &gtk::Popover, at: Option<(gtk::Widget, gdk::Rectangle)>) {
        let from_list = self.side.has_focus();
        self.pop_near(popover, at);
        let (canvas, list) = (self.canvas.downgrade(), self.side.list().downgrade());
        focus_after(popover, &self.canvas, move || {
            let list = list.upgrade().filter(|list| from_list && list.is_mapped());
            if let Some(list) = list {
                list.grab_focus();
            } else if let Some(canvas) = canvas.upgrade() {
                canvas.grab_focus();
            }
        });
    }

    fn copy(&self, as_links: bool) {
        let plan = self.canvas.plan();
        let mut tasks = self.subjects();
        // In the order of the days, not in the order they were selected.
        tasks.sort_by_key(|task| (task.schedule.span().is_none(), task.schedule.span()));
        let catalog = self.context.data.catalog();
        let today = plan.days.date(plan.today);
        let day = |day: Option<jiff::civil::Date>| {
            day.map(|day| format::short_date(day, today)).unwrap_or_default()
        };
        let rows: Vec<_> = tasks
            .into_iter()
            .map(|task| {
                let status = catalog.statuses.get(&task.status);
                let people = task.assignees.iter().filter_map(|id| catalog.contacts.get(id));
                let people: Vec<_> = people.map(|person| person.name.as_str()).collect();
                Copied {
                    cells: vec![
                        status.map(|status| status.name.clone()).unwrap_or_default(),
                        people.join(", "),
                        day(task.schedule.start()),
                        day(task.schedule.due()),
                    ],
                    title: task.title,
                    link: task.permalink,
                }
            })
            .collect();
        if as_links {
            copy::put(&self.canvas, &copy::links(&rows), &copy::links_html(&rows));
        } else {
            let names = COPIED.map(str::to_owned);
            copy::put(&self.canvas, &copy::table(&names, &rows), &copy::table_html(&names, &rows));
        }
    }
}
