//! What the user can do to tasks and columns: commands, menus and the clipboard.

use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Property, Sort, Task, TaskId};
use ui_kit::{Choice, Command, CommandGroup, Mark, Pick, picker, pop_at, property_text};

use crate::columns::{self, available, default_width};
use crate::content::part_kind;
use crate::copy::{self, Copied};
use crate::lines::Line;
use crate::row::{PAD, Zone, text_start};
use crate::view::TableView;
use crate::{change, pick};

impl TableView {
    /// The tasks a command changes: the selected ones, or else the one under the cursor.
    pub fn subjects(&self) -> Vec<Task> {
        let selection = &self.cx.selection;
        let mut ids = selection.ids();
        if ids.is_empty() {
            ids.extend(selection.cursor());
        }
        ids.into_iter().filter_map(|id| self.cx.data.task(id)).collect()
    }

    pub fn all_commands(&self) -> Vec<Command> {
        use CommandGroup::{Tasks, View};
        let command = |id, title: &str, group, keys: &[&'static str], run: fn(&Rc<Self>)| {
            Command::new(id, title, group, self.call(run)).keys(keys)
        };
        let on_tasks = |command: Command| {
            let selection = self.cx.selection.clone();
            command.when(move || !selection.is_empty() || selection.cursor().is_some())
        };
        let mut commands = vec![
            command("open-task", "Open the task", Tasks, &["Return"], |t| t.open()),
            command("edit-cell", "Change the value at the cursor", Tasks, &["F2"], |this| {
                this.edit_cell(this.cursor_line.get(), this.column.get());
            })
            .also("rename title edit"),
        ];
        if self.is_my_work() {
            let complete = command("complete", "Complete", Tasks, &["x"], |t| {
                t.complete_subjects();
            });
            commands.push(on_tasks(complete).also("done finish check"));
        } else {
            commands.push(on_tasks(
                command("pick-task", "Select or deselect", Tasks, &["x"], |t| t.toggle_picked())
                    .also("check mark"),
            ));
            let complete = command("complete", "Complete", Tasks, &["<Control>Return"], |t| {
                t.complete_subjects();
            });
            commands.push(on_tasks(complete).also("done finish check"));
        }
        let picked = self.this.clone();
        commands.extend([
            command("select-all", "Select all", Tasks, &["<Control>a"], |t| t.select_all()),
            command("select-none", "Clear the selection", Tasks, &["Escape"], |t| t.clear_picked())
                .when(move || picked.upgrade().is_some_and(|this| this.has_picked())),
            on_tasks(command("move-dates", "Move the dates", Tasks, &["<Shift>d"], |this| {
                this.shift_dates(this.grid.upcast_ref(), this.cursor_area());
            }))
            .also("shift reschedule postpone delay"),
            on_tasks(command("copy-tasks", "Copy", Tasks, &["<Control>c"], |t| t.copy(false)))
                .also("clipboard text"),
            on_tasks(command("copy-links", "Copy as links", Tasks, &["<Shift><Control>l"], |t| {
                t.copy(true);
            }))
            .also("clipboard url"),
            on_tasks(command("delete-tasks", "Delete", Tasks, &["Delete"], |t| t.delete()))
                .also("remove trash recycle bin"),
            command("open-all", "Expand all", View, &["plus", "equal", "KP_Add"], |t| {
                t.fold_all(true);
            })
            .also("unfold subtasks"),
            command("close-all", "Collapse all", View, &["minus", "KP_Subtract"], |t| {
                t.fold_all(false);
            })
            .also("fold subtasks"),
        ]);
        if self.is_my_work() {
            return commands;
        }
        commands.extend([
            command("add-here", "Add a task in this group", Tasks, &["n"], |t| t.add_here())
                .also("new create"),
            command("group-by", "Group by…", View, &["g"], |t| t.tools.open_groups(t)),
            command("columns", "Show or hide columns", View, &["c"], |t| t.tools.open_columns(t))
                .also("fields"),
            command("saved-views", "Saved views", View, &["v"], |t| t.tools.open_saved(t))
                .also("keep arrangement"),
            command("sort-column", "Sort by this column", View, &["o"], |this| {
                this.sort_by(this.column.get());
            })
            .also("order ascending descending"),
            command("hide-column", "Hide this column", View, &["h"], |this| {
                this.hide_column(this.column.get());
            }),
            command("column-left", "Move this column left", View, &["<Shift>Left"], |this| {
                this.move_column(-1);
            }),
            command("column-right", "Move this column right", View, &["<Shift>Right"], |this| {
                this.move_column(1);
            }),
            command("column-wider", "Make this column wider", View, &["greater"], |this| {
                this.widen_column(20);
            }),
            command("column-narrower", "Make this column narrower", View, &["less"], |this| {
                this.widen_column(-20);
            }),
        ]);
        commands
    }

    pub fn has_picked(&self) -> bool {
        self.picked.get() && !self.cx.selection.is_empty()
    }

    pub fn open(&self) {
        let line = self.cursor_line.get();
        match self.grid.lines().get(line) {
            Some(Line::Task(_, id)) if self.cursor.borrow().is_some() => {
                self.cx.navigate.open_task(id);
            }
            Some(Line::Heading(_)) => self.toggle_fold(line),
            Some(Line::Add(_)) => self.start_adding(line),
            _ => {}
        }
    }

    pub fn complete(&self, ids: Vec<TaskId>) {
        let tasks: Vec<_> = ids.into_iter().filter_map(|id| self.cx.data.task(id)).collect();
        pick::submit(&self.cx.edits, change::complete(&tasks, &self.cx.data.catalog()));
    }

    fn complete_subjects(&self) {
        pick::submit(&self.cx.edits, change::complete(&self.subjects(), &self.cx.data.catalog()));
    }

    /// Without asking first: there is an Undo button, and the recycle bin.
    pub fn delete(&self) {
        pick::submit(&self.cx.edits, change::delete(&self.subjects()));
    }

    pub fn shift_dates(&self, parent: &gtk::Widget, at: gdk::Rectangle) {
        let tasks = self.subjects();
        if !tasks.is_empty() {
            self.pop(&pick::shift(tasks, &self.cx), parent, at);
        }
    }

    fn copy(&self, as_links: bool) {
        let tasks = self.subjects();
        let lines = self.grid.lines();
        let layout = self.grid.layout();
        // In the order of the table, not in the order they were selected.
        let mut tasks: Vec<_> =
            tasks.into_iter().map(|task| (lines.line_of(task.id), task)).collect();
        tasks.sort_by_key(|(line, _)| line.unwrap_or(usize::MAX));
        let names: Vec<_> = layout.places.iter().map(|place| place.name.clone()).collect();
        let rows: Vec<_> = tasks
            .into_iter()
            .map(|(line, task)| {
                use crate::grid::Source;
                let content = line.map(|line| self.content(line)).unwrap_or_default();
                Copied {
                    title: task.title,
                    link: task.permalink,
                    cells: content.cells.iter().skip(1).map(|cell| cell.plain()).collect(),
                }
            })
            .collect();
        if as_links {
            copy::put(&self.grid, &copy::links(&rows), &copy::links_html(&rows));
        } else {
            let html = copy::table_html(&names, &rows);
            copy::put(&self.grid, &copy::table(&names, &rows), &html);
        }
    }

    // Columns

    /// Ascending, then descending, then back to the shared manual order.
    pub fn sort_by(&self, column: usize) {
        let Some((property, _)) = self.columns.borrow().get(column).copied() else { return };
        self.cx.options.update(|settings| {
            settings.sort = match settings.sort {
                Sort::By { property: now, descending: false } if now == property => {
                    Sort::By { property, descending: true }
                }
                Sort::By { property: now, descending: true } if now == property => Sort::Manual,
                _ => Sort::By { property, descending: false },
            };
        });
    }

    pub fn hide_column(&self, column: usize) {
        if column == 0 {
            return;
        }
        if column < self.columns.borrow().len() {
            self.columns.borrow_mut().remove(column);
        }
        self.store_columns();
    }

    fn move_column(&self, step: isize) {
        let from = self.column.get();
        let to = if step < 0 { from.saturating_sub(1) } else { from + 2 };
        let count = self.columns.borrow().len();
        if from == 0 || to == 0 || to > count {
            return;
        }
        let moved = columns::moved(self.columns.borrow().clone(), from, to);
        self.columns.replace(moved);
        self.store_columns();
        self.set_column(from.saturating_add_signed(step));
    }

    fn widen_column(&self, by: i32) {
        let column = self.column.get();
        let layout = self.grid.layout();
        if let Some(place) = layout.places.get(column) {
            self.set_width(column, place.width + by);
            self.store_columns();
        }
    }

    pub fn group_picker(&self) -> gtk::Popover {
        let catalog = self.cx.data.catalog();
        let folder = match self.cx.data.scope() {
            Some(model::Scope::Folder(id)) => Some(id),
            _ => None,
        };
        let choices = std::iter::once(Choice::new(None, Mark::None, "None"))
            .chain(
                available(&catalog, folder)
                    .into_iter()
                    .filter(|property| *property != Property::Title)
                    .map(|p| Choice::new(Some(p), Mark::None, property_text(p, &catalog))),
            )
            .collect();
        let options = self.cx.options.clone();
        let now = vec![options.get().group];
        picker("Group by", choices, now, Pick::One, move |picked| {
            if let Some(group) = picked.first() {
                options.update(|settings| settings.group = *group);
            }
        })
    }

    pub fn column_picker(&self) -> gtk::Popover {
        let catalog = self.cx.data.catalog();
        let folder = match self.cx.data.scope() {
            Some(model::Scope::Folder(id)) => Some(id),
            _ => None,
        };
        let now: Vec<_> = self.columns.borrow().iter().map(|(property, _)| *property).collect();
        let choices = available(&catalog, folder)
            .into_iter()
            .filter(|property| *property != Property::Title)
            .map(|property| Choice {
                detail: if part_kind(property) == "field" { "field".into() } else { String::new() },
                ..Choice::new(property, Mark::None, property_text(property, &catalog))
            })
            .collect();
        let weak = self.this.clone();
        picker("Find a column", choices, now, Pick::Many, move |picked| {
            let Some(this) = weak.upgrade() else { return };
            {
                let mut columns = this.columns.borrow_mut();
                columns.retain(|(shown, _)| *shown == Property::Title || picked.contains(shown));
                for property in picked {
                    if !columns.iter().any(|(shown, _)| shown == property) {
                        columns.push((*property, default_width(*property, &catalog)));
                    }
                }
            }
            this.store_columns();
        })
    }

    pub fn column_menu(&self, column: usize, parent: &gtk::Widget, at: gdk::Rectangle) {
        let Some((property, _)) = self.columns.borrow().get(column).copied() else { return };
        self.column.set(column);
        let count = self.columns.borrow().len();
        let actions = gio::SimpleActionGroup::new();
        let sort = |descending| {
            move |this: &Rc<Self>| {
                let sort = Sort::By { property, descending };
                this.cx.options.update(|settings| settings.sort = sort);
            }
        };
        type Entry = (&'static str, &'static str, bool, Box<dyn Fn(&Rc<TableView>)>);
        let sections: [Vec<Entry>; 3] = [
            vec![
                ("up", "Sort ascending", true, Box::new(sort(false))),
                ("down", "Sort descending", true, Box::new(sort(true))),
            ],
            vec![(
                "group",
                "Group by this column",
                column > 0,
                Box::new(move |this| {
                    this.cx.options.update(|settings| settings.group = Some(property));
                }),
            )],
            vec![
                ("left", "Move left", column > 1, Box::new(|this| this.move_column(-1))),
                (
                    "right",
                    "Move right",
                    column > 0 && column + 1 < count,
                    Box::new(|this| this.move_column(1)),
                ),
                ("hide", "Hide", column > 0, Box::new(move |this| this.hide_column(column))),
            ],
        ];
        let menu = gio::Menu::new();
        for entries in sections {
            let section = gio::Menu::new();
            for (id, title, enabled, run) in entries {
                let action = gio::SimpleAction::new(id, None);
                action.set_enabled(enabled);
                let weak = self.this.clone();
                action.connect_activate(move |_, _| {
                    if let Some(this) = weak.upgrade() {
                        run(&this);
                    }
                });
                section.append(Some(title), Some(&format!("column.{id}")));
                actions.add_action(&action);
            }
            menu.append_section(None, &section);
        }
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        popover.insert_action_group("column", Some(&actions));
        self.pop(popover.upcast_ref(), parent, at);
    }

    // Menus and popovers

    fn cursor_area(&self) -> gdk::Rectangle {
        self.grid.cell_area(self.cursor_line.get(), Zone::Cell(self.column.get()))
    }

    pub fn menu_at_cursor(&self) {
        if self.cursor_task().is_some() {
            let area = self.cursor_area();
            self.row_menu(gdk::Rectangle::new(area.x() + PAD, area.y(), 1, area.height()));
        }
    }

    pub fn row_menu(&self, at: gdk::Rectangle) {
        let menu = gio::Menu::new();
        let sections: [&[(&str, &str)]; 4] = [
            &[("Open", "view.open-task"), ("Complete", "view.complete")],
            &[
                ("Status…", "task.set-status"),
                ("Assignees…", "task.set-assignees"),
                ("Due date…", "task.set-due"),
                ("Move the dates…", "view.move-dates"),
                ("Importance…", "task.set-importance"),
                ("Location…", "task.set-folders"),
            ],
            &[("Copy", "view.copy-tasks"), ("Copy as links", "view.copy-links")],
            &[("Delete", "view.delete-tasks")],
        ];
        for entries in sections {
            let section = gio::Menu::new();
            for (title, action) in entries {
                section.append(Some(title), Some(action));
            }
            menu.append_section(None, &section);
        }
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_has_arrow(false);
        self.pop(popover.upcast_ref(), self.grid.upcast_ref(), at);
    }

    /// Opens a popover at a place inside `near`. It hangs on the view itself, because a row can
    /// be handed to another line while it is open.
    pub fn pop(&self, popover: &gtk::Popover, near: &gtk::Widget, at: gdk::Rectangle) {
        let corner = gtk::graphene::Point::new(at.x() as f32, at.y() as f32);
        let corner = near.compute_point(&self.root, &corner).unwrap_or(corner);
        let (x, y) = (corner.x() as i32, corner.y() as i32);
        // Next to the edge if the cell is scrolled away.
        let x = x.clamp(0, (self.root.width() - 1).max(0));
        let y = y.clamp(0, (self.root.height() - 1).max(0));
        let at = gdk::Rectangle::new(x, y, at.width().max(1), at.height().max(1));
        pop_at(popover, &self.root, Some(at));
        self.focus_after(popover);
    }

    /// Brings the focus back to the table when a popover closes.
    pub fn focus_after(&self, popover: &gtk::Popover) {
        let weak = self.this.clone();
        popover.connect_closed(move |_| {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    this.take_focus_back();
                }
            });
        });
    }

    /// After a popover closed, unless the focus went on to something else on purpose.
    fn take_focus_back(&self) {
        let focus = self.root.root().and_then(|root| root.focus());
        let is_elsewhere = focus.is_some_and(|focus| {
            focus.is_mapped()
                && (focus.ancestor(gtk::Popover::static_type()).is_some()
                    || focus.ancestor(adw::Dialog::static_type()).is_some()
                    || focus.is::<gtk::Text>())
        });
        if !is_elsewhere && self.editing.borrow().is_none() {
            self.grid.grab_focus();
        }
    }

    /// Where a picker for this property opens: at its cell, or at the title if it has none.
    pub fn anchor_of(
        &self,
        task: TaskId,
        property: Property,
    ) -> Option<(gtk::Widget, gdk::Rectangle)> {
        let lines = self.grid.lines();
        let line = if self.cursor_task() == Some(task) {
            self.cursor_line.get()
        } else {
            lines.line_of(task)?
        };
        let layout = self.grid.layout();
        let column = layout.places.iter().position(|place| place.property == property).unwrap_or(0);
        let area = self.grid.cell_area(line, Zone::Cell(column));
        let x = if column == 0 {
            text_start(self.grid.row(line).as_ref(), &layout).x() as i32
        } else {
            // At the edge if the column is scrolled out of view.
            (area.x() + PAD).clamp(layout.pinned(), (self.grid.width() - 1).max(layout.pinned()))
        };
        Some((self.grid.clone().upcast(), gdk::Rectangle::new(x, area.y(), 1, area.height())))
    }
}
