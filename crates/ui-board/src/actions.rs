//! What can be done to the selected cards besides moving them, and the menu that offers it.

use std::rc::Rc;

use gtk::gdk;
use gtk::prelude::*;
use model::{Property, Task, TaskId};
use ui_kit::change::{self, shift_picker, submit};
use ui_kit::copy::{self, Copied};
use ui_kit::{Command, CommandGroup, focus_after, format, importance_text, pop_at, task_menu};

use crate::board::Board;
use crate::page::Page;

/// What is copied of a card, after its title. The table copies its columns; a card has no such
/// choice.
const COPIED: [&str; 5] = ["Title", "Status", "Assignees", "Due date", "Importance"];

/// The commands behind the entries of [`task_menu`]. They have the names and keys of the table.
pub fn commands(board: &Rc<Board>) -> Vec<Command> {
    let command = |id, title: &str, keys: &[&'static str], also, run: fn(&Board)| {
        Command::new(id, title, CommandGroup::Tasks, board.call(run)).keys(keys).also(also)
    };
    // Only if this is so for at least one of the tasks.
    let when = |command: Command, is_so: fn(&Board, &Task) -> bool| {
        let weak = Rc::downgrade(board);
        command.when(move || {
            weak.upgrade().is_some_and(|board| {
                let mut ids = board.subject_ids().into_iter();
                let data = &board.shared.context.data;
                ids.any(|id| data.task(id).is_some_and(|task| is_so(&board, &task)))
            })
        })
    };
    let on_tasks = |command| when(command, |_, _| true);
    vec![
        on_tasks(command("open-task", "Open the task", &["Return"], "", Board::open)),
        when(
            command("complete", "Complete", &["<Control>Return"], "done finish check", |board| {
                let data = &board.shared.context.data;
                submit(
                    &board.shared.context.edits,
                    change::complete(&board.subjects(), &data.catalog()),
                );
            }),
            |board, task| {
                let catalog = board.shared.context.data.catalog();
                change::complete(std::slice::from_ref(task), &catalog).is_some()
            },
        ),
        when(
            command(
                "move-dates",
                "Move the dates",
                &["<Shift>d"],
                "shift reschedule postpone delay",
                Board::shift_dates,
            ),
            |_, task| task.schedule.due().is_some(),
        ),
        on_tasks(command("copy-tasks", "Copy", &["<Control>c"], "clipboard text", |b| {
            b.copy(false)
        })),
        on_tasks(command(
            "copy-links",
            "Copy as links",
            &["<Shift><Control>l"],
            "clipboard url",
            |b| b.copy(true),
        )),
        on_tasks(command(
            "delete-tasks",
            "Move to the recycle bin",
            &["Delete"],
            "delete remove trash",
            |board| submit(&board.shared.context.edits, change::delete(&board.subjects())),
        )),
    ]
}

impl Board {
    /// The tasks a command changes: the selected ones, or else the one under the cursor.
    fn subjects(&self) -> Vec<Task> {
        let ids = self.subject_ids().into_iter();
        ids.filter_map(|id| self.shared.context.data.task(id)).collect()
    }

    fn subject_ids(&self) -> Vec<TaskId> {
        let selection = &self.shared.context.selection;
        let mut ids = selection.ids();
        if ids.is_empty() {
            ids.extend(selection.cursor());
        }
        ids
    }

    pub fn open(&self) {
        if let Some(id) = self.shared.context.selection.cursor() {
            self.shared.context.navigate.open_task(id);
        }
    }

    fn shift_dates(&self) {
        let tasks = self.subjects();
        let cursor = self.shared.context.selection.cursor();
        let at = cursor.and_then(|id| self.area_of(id, Property::Due));
        if !tasks.is_empty() {
            self.pop(&shift_picker(tasks, &self.shared.context), at);
        }
    }

    fn copy(&self, as_links: bool) {
        // In the order of the board, not in the order they were selected.
        let shown: Vec<TaskId> = self
            .page()
            .map(|page| page.cells().flat_map(|cell| cell.ids()).collect())
            .unwrap_or_default();
        let mut tasks = self.subjects();
        tasks.sort_by_cached_key(|task| {
            shown.iter().position(|id| *id == task.id).unwrap_or(usize::MAX)
        });
        let data = &self.shared.context.data;
        let (catalog, today) = (data.catalog(), data.clock().today());
        let rows: Vec<_> = tasks
            .into_iter()
            .map(|task| {
                let status = catalog.statuses.get(&task.status);
                let people = task.assignees.iter().filter_map(|id| catalog.contacts.get(id));
                let people: Vec<_> = people.map(|person| person.name.as_str()).collect();
                let due = task.schedule.due();
                Copied {
                    cells: vec![
                        status.map(|status| status.name.clone()).unwrap_or_default(),
                        people.join(", "),
                        due.map(|due| format::short_date(due, today)).unwrap_or_default(),
                        importance_text(task.importance).to_owned(),
                    ],
                    title: task.title,
                    link: task.permalink,
                }
            })
            .collect();
        if as_links {
            copy::put(&self.root, &copy::links(&rows), &copy::links_html(&rows));
        } else {
            let names = COPIED.map(str::to_owned);
            copy::put(&self.root, &copy::table(&names, &rows), &copy::table_html(&names, &rows));
        }
    }

    /// The menu for the card at a point, with that card selected unless it is already.
    pub fn menu_at(&self, x: f64, y: f64) {
        let Some((id, spot)) = self.card_at(x, y).and_then(|(card, _)| self.identify(card)) else {
            return;
        };
        let selection = &self.shared.context.selection;
        // The menu is about the selection if the click was on it.
        let ids = if selection.contains(id) { selection.ids() } else { vec![id] };
        if ids.len() == 1 {
            self.pivot.set(Some(id));
        }
        self.pointing.set(true);
        self.root.grab_focus();
        self.select(ids, id, spot);
        self.pointing.set(false);
        self.pop(&task_menu(&[]), Some(gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    }

    pub fn menu_at_cursor(&self) {
        let cursor = self.shared.context.selection.cursor();
        let at = cursor.and_then(|id| self.area_of(id, Property::Title));
        // Without a card, because its column is collapsed, there would be no place for it.
        if let Some(at) = at {
            self.pop(&task_menu(&[]), Some(gdk::Rectangle::new(at.x(), at.y(), 1, at.height())));
        }
    }

    fn pop(&self, popover: &gtk::Popover, at: Option<gdk::Rectangle>) {
        pop_at(popover, &self.root, at);
        focus_after(
            popover,
            &self.root,
            self.call(|board| {
                board.root.grab_focus();
            }),
        );
    }

    /// Where a value of a card is, or the whole card if it does not show that one. Scrolls there.
    pub fn area_of(&self, task: TaskId, property: Property) -> Option<gdk::Rectangle> {
        let page = self.page()?;
        let key = self.shared.cursor.borrow().as_ref().map(|(_, key)| key.clone());
        let (place, index) = page.find(task, key.as_ref())?;
        let root = self.root.upcast_ref::<gtk::Widget>();
        let bounds = page.card_bounds(root, place, index)?;
        let value = page.cell(place)?.card(task).and_then(|card| card.place_of(property));
        let bounds = value.map_or(bounds, |value| value.offset_r(bounds.x(), bounds.y()));
        // Scrolling moves the widgets only in the next frame, so add the way they will go.
        let at = |page: &Page| {
            (page.sideways().value(), page.upright(place).map_or(0.0, |up| up.value()))
        };
        let before = at(&page);
        page.reveal(place, index);
        let after = at(&page);
        let bounds = bounds.offset_r((before.0 - after.0) as f32, (before.1 - after.1) as f32);
        let seen = page.root.compute_bounds(root)?.intersection(&bounds)?;
        Some(gdk::Rectangle::new(
            seen.x() as i32,
            seen.y() as i32,
            seen.width() as i32,
            seen.height() as i32,
        ))
    }
}
