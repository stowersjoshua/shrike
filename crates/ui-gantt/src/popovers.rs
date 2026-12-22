//! Menus and small forms that open on the chart.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Edit, EditBatch, LinkId, LinkKind, MINUTES_PER_DAY, TaskId};
use timeline::{End, Hit, Point, check_link, describe_link};
use ui_kit::{Choice, Mark, Pick, describe, picker, pop_at};

use crate::canvas::Layer;
use crate::chart::Zone;
use crate::edit::Kind;
use crate::view::Gantt;

/// The kinds of links in the order of the form, in words.
const KINDS: [(LinkKind, &str); 4] = [
    (LinkKind::FinishToStart, "Starts after the other finishes"),
    (LinkKind::StartToStart, "Starts after the other starts"),
    (LinkKind::FinishToFinish, "Finishes after the other finishes"),
    (LinkKind::StartToFinish, "Finishes after the other starts"),
];

impl Gantt {
    /// Opens a popover on the canvas and gives the focus back when it closes.
    fn open(&self, popover: &gtk::Popover, at: Option<gdk::Rectangle>) {
        let center = || {
            let chart = self.chart.borrow();
            gdk::Rectangle::new(chart.frame.width as i32 / 2, chart.frame.header as i32, 1, 1)
        };
        pop_at(popover, &self.canvas, Some(at.unwrap_or_else(center)));
        let back = self.call(|this| {
            this.canvas.grab_focus();
        });
        let back = Rc::new(back);
        popover.connect_closed(move |_| {
            let back = back.clone();
            glib::idle_add_local_once(move || back());
        });
    }

    /// Below the cursor's bar or row.
    fn at_cursor(&self) -> Option<gdk::Rectangle> {
        self.place_of(self.context.selection.cursor()?)
    }

    /// The row of the cursor, which can also be a folder.
    fn at_cursor_row(&self) -> Option<gdk::Rectangle> {
        let row = self.marks.borrow().cursor?;
        self.place_of_row(self.chart.borrow().rows.position(row)?)
    }

    // ---- Context menu ----

    pub fn menu_at(&self, x: f64, y: f64) {
        self.finish_nudge();
        self.canvas.grab_focus();
        self.marks.borrow_mut().pointer = Some(Point { x, y });
        let (row, link) = {
            let chart = self.chart.borrow();
            let link = match chart.interaction.hover() {
                Some(Hit::Link(link)) if chart.zone(x, y) == Zone::Timeline => Some(link),
                _ => None,
            };
            (chart.row_at(y), link)
        };
        if let Some(link) = link {
            self.edit_link(link, Some(Point { x, y }));
            return;
        }
        let Some(row) = row else { return };
        let task = self.chart.borrow().row(row).and_then(|row| row.task());
        // A click on one of several selected tasks is about all of them.
        if !task.is_some_and(|task| self.context.selection.contains(task)) {
            self.select_row(row, gdk::ModifierType::empty());
        }
        self.open_menu(gdk::Rectangle::new(x as i32, y as i32, 1, 1));
    }

    pub fn menu_at_cursor(&self) {
        if let Some(at) = self.at_cursor().or_else(|| self.at_cursor_row()) {
            self.open_menu(at);
        }
    }

    fn open_menu(&self, at: gdk::Rectangle) {
        let popover = gtk::PopoverMenu::from_model(Some(&self.context_menu()));
        popover.set_has_arrow(false);
        self.open(popover.upcast_ref(), Some(at));
    }

    /// The commands of the application are named by their actions, so that the menu does the same
    /// as the keys.
    fn context_menu(&self) -> gio::Menu {
        let menu = gio::Menu::new();
        let add = |items: &[(&str, &str)]| {
            let section = gio::Menu::new();
            for (title, action) in items {
                section.append(Some(title), Some(action));
            }
            menu.append_section(None, &section);
        };
        if self.context.selection.cursor().is_none() {
            add(&[("Expand all", "view.expand-all"), ("Collapse all", "view.collapse-all")]);
            return menu;
        }
        add(&[
            ("Status…", "task.set-status"),
            ("Assignees…", "task.set-assignees"),
            ("Start date…", "task.set-start"),
            ("Due date…", "task.set-due"),
        ]);
        add(&[
            ("Link to a task that waits…", "view.link-to"),
            ("Link to a task before…", "view.link-from"),
            ("Change or remove a link…", "view.edit-links"),
            ("Move with linked tasks…", "view.move-chain"),
        ]);
        add(&[("New subtask", "win.new-subtask"), ("Open in Wrike", "win.open-in-wrike")]);
        add(&[("Move to the recycle bin", "view.delete-tasks")]);
        menu
    }

    // ---- Links ----

    /// Asks for the other end of a new link. `end` is the side of this task it leaves from.
    pub fn ask_link(&self, end: End) {
        let Some(task) = self.context.selection.cursor() else { return };
        let choices = {
            let chart = self.chart.borrow();
            let mut seen = std::collections::HashSet::from([task]);
            let rows = chart.rows.as_slice().iter().filter_map(|row| row.task());
            rows.filter(|id| seen.insert(*id))
                .filter_map(|id| chart.plan.task(id))
                .map(|other| Choice {
                    detail: timeline::dates(&other.schedule, chart.today),
                    ..Choice::new(other.id, self.status_mark(&chart, other), &other.title)
                })
                .collect()
        };
        let weak = self.this.clone();
        let placeholder = match end {
            End::Finish => "Which task waits for this one?",
            End::Start => "Which task does this one wait for?",
        };
        let popover = picker(placeholder, choices, Vec::new(), Pick::One, move |picked| {
            if let (Some(this), Some(other)) = (weak.upgrade(), picked.first()) {
                match end {
                    End::Finish => this.add_link(task, *other),
                    End::Start => this.add_link(*other, task),
                }
            }
        });
        self.open(&popover, self.at_cursor());
    }

    fn status_mark(&self, chart: &crate::chart::Chart, task: &model::Task) -> Mark {
        let status = chart.plan.catalog().statuses.get(&task.status);
        status.map_or(Mark::None, |status| Mark::Status(status.color))
    }

    fn add_link(&self, predecessor: TaskId, successor: TaskId) {
        let kind = LinkKind::FinishToStart;
        let (verdict, done) = {
            let chart = self.chart.borrow();
            let title = |id| chart.plan.task(id).map_or("the task", |t| t.title.as_str());
            let verdict = check_link(&chart.plan, predecessor, successor, kind)
                .map_err(|refusal| refusal.message(&chart.plan));
            (verdict, format!("Linked “{}” to “{}”", title(predecessor), title(successor)))
        };
        match verdict {
            Ok(()) => {
                self.say(&done);
                let edit = Edit::AddLink { predecessor, successor, kind, lag: 0 };
                self.context.edits.submit_one(done, edit);
            }
            Err(reason) => self.explain(vec![reason]),
        }
    }

    /// The links of the task at the cursor, to choose one.
    pub fn ask_links(&self) {
        let Some(task) = self.context.selection.cursor() else { return };
        let choices: Vec<_> = {
            let chart = self.chart.borrow();
            let links = chart.plan.links().iter();
            links
                .filter(|link| link.predecessor == task || link.successor == task)
                .map(|link| {
                    let after = link.successor == task;
                    let other = if after { link.predecessor } else { link.successor };
                    let title = chart.plan.task(other).map_or("A task elsewhere", |t| &t.title);
                    let detail = if after { "before" } else { "after" };
                    let icon = if after { "go-previous-symbolic" } else { "go-next-symbolic" };
                    let choice = Choice::new(link.id, Mark::Icon(icon), title);
                    Choice { detail: detail.into(), ..choice }
                })
                .collect()
        };
        if choices.is_empty() {
            self.explain(vec!["This task has no links yet. Press R to add one.".into()]);
            return;
        }
        let weak = self.this.clone();
        let placeholder = "Which link?";
        let popover = picker(placeholder, choices, Vec::new(), Pick::One, move |picked| {
            if let (Some(this), Some(link)) = (weak.upgrade(), picked.first().copied()) {
                this.marks.borrow_mut().link = Some(link);
                let open = this.call(move |this| this.edit_link(link, None));
                // After the picker is gone, which gives the focus back to the canvas.
                glib::timeout_add_local_once(std::time::Duration::from_millis(50), open);
            }
        });
        self.open(&popover, self.at_cursor());
    }

    /// A small form for the kind of a link, its lag, and removing it.
    pub fn edit_link(&self, id: LinkId, at: Option<Point>) {
        let (link, text) = {
            let chart = self.chart.borrow();
            let Some(link) = chart.plan.link(id).copied() else { return };
            let title = |id| chart.plan.task(id).map_or("A task elsewhere", |t| t.title.as_str());
            self.say(&describe_link(&chart.plan, &link));
            (link, format!("“{}” waits for “{}”", title(link.successor), title(link.predecessor)))
        };
        self.marks.borrow_mut().link = Some(id);
        self.canvas.redraw(&[Layer::Front]);

        let title = gtk::Label::builder()
            .label(&text)
            .wrap(true)
            .xalign(0.0)
            .max_width_chars(36)
            .css_classes(["heading"])
            .build();
        let names: Vec<&str> = KINDS.iter().map(|(_, name)| *name).collect();
        let kind = gtk::DropDown::from_strings(&names);
        let now = KINDS.iter().position(|(kind, _)| *kind == link.kind).unwrap_or(0);
        kind.set_selected(now as u32);
        describe::set_label(&kind, "Kind of link");
        kind.set_widget_name("link-kind");

        let lag = gtk::SpinButton::with_range(-999.0, 999.0, 1.0);
        let days = link.lag as f64 / MINUTES_PER_DAY as f64;
        lag.set_digits(if days.fract() == 0.0 { 0 } else { 2 });
        lag.set_value(days);
        // Hundredths of a day are not exact, so only another text is another lag.
        let shown = lag.text();
        lag.set_hexpand(true);
        describe::set_label(&lag, "Working days between them");
        lag.set_widget_name("link-lag");
        let lag_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        lag_row.append(&lag);
        lag_row.append(&gtk::Label::new(Some("working days between")));

        let remove =
            gtk::Button::builder().label("Remove link").css_classes(["destructive-action"]).build();
        remove.set_widget_name("remove-link");
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(10)
            .margin_end(10)
            .build();
        content.append(&title);
        content.append(&kind);
        content.append(&lag_row);
        content.append(&remove);
        let popover = gtk::Popover::builder().child(&content).has_arrow(false).build();

        // Applied when the form closes, so that a kind and a lag are one edit.
        let keep = Rc::new(Cell::new(true));
        remove.connect_clicked({
            let (popover, keep) = (popover.downgrade(), keep.clone());
            let remove = self.call(move |this| this.remove_link(id));
            move |_| {
                keep.set(false);
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                remove();
            }
        });
        let escape = gtk::EventControllerKey::new();
        escape.set_propagation_phase(gtk::PropagationPhase::Capture);
        escape.connect_key_pressed({
            let keep = keep.clone();
            move |_, key, _, _| {
                if key == gdk::Key::Escape {
                    keep.set(false);
                }
                glib::Propagation::Proceed
            }
        });
        popover.add_controller(escape);
        lag.connect_activate({
            let popover = popover.downgrade();
            move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }
        });
        let weak = self.this.clone();
        popover.connect_closed(move |_| {
            let Some(this) = weak.upgrade() else { return };
            // Somebody else may have changed or removed the link meanwhile. Only what was changed
            // here is taken from the form.
            let current = this.chart.borrow().plan.link(id).copied();
            if let Some(current) = current.filter(|_| keep.get()) {
                let chosen = KINDS.get(kind.selected() as usize).map(|k| k.0);
                let kind = chosen.filter(|kind| *kind != link.kind).unwrap_or(current.kind);
                lag.update(); // Takes over a number that was typed and not confirmed.
                let minutes = if lag.text() == shown {
                    current.lag
                } else {
                    (lag.value() * MINUTES_PER_DAY as f64).round() as i64
                };
                if (kind, minutes) != (current.kind, current.lag) {
                    let edit = Edit::ChangeLink { link: id, kind, lag: minutes };
                    this.context.edits.submit_one("Link changed", edit);
                }
            }
            this.marks.borrow_mut().link = None;
            this.canvas.redraw(&[Layer::Front]);
        });
        let at = at.map(|at| gdk::Rectangle::new(at.x as i32, at.y as i32, 1, 1));
        self.open(&popover, at.or_else(|| self.at_cursor()));
    }

    pub fn remove_marked_link(&self) {
        let link = self.marks.borrow().link;
        if let Some(link) = link {
            self.remove_link(link);
        }
    }

    fn remove_link(&self, id: LinkId) {
        self.marks.borrow_mut().link = None;
        let text = {
            let chart = self.chart.borrow();
            let Some(link) = chart.plan.link(id) else { return };
            let title = |id| chart.plan.task(id).map_or("a task elsewhere", |t| t.title.as_str());
            format!("link from “{}” to “{}”", title(link.predecessor), title(link.successor))
        };
        let done = format!("Removed the {text}");
        self.say(&done);
        let batch = EditBatch::one(format!("Remove the {text}"), Edit::RemoveLink(id));
        self.context.edits.submit(done, batch);
    }

    // ---- The whole chain ----

    /// Asks how far to move a task with everything that is linked to it, and shows the result
    /// while the number is typed.
    pub fn ask_chain(&self) {
        let Some(task) = self.context.selection.cursor() else { return };
        self.finish_nudge();
        if !self.try_nudge(task, Kind::Chain, 1) {
            return;
        }
        let days = gtk::SpinButton::with_range(-999.0, 999.0, 1.0);
        days.set_value(1.0);
        describe::set_label(&days, "Working days to move the chain by");
        days.set_widget_name("chain-days");
        let move_it =
            gtk::Button::builder().label("Move").css_classes(["suggested-action"]).build();
        move_it.set_widget_name("chain-move");
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        line.append(&days);
        line.append(&gtk::Label::new(Some("working days")));
        line.append(&move_it);
        let title = gtk::Label::builder()
            .label("Move the task and everything linked to it")
            .xalign(0.0)
            .css_classes(["heading"])
            .build();
        let hint = gtk::Label::builder()
            .label("A negative number moves it earlier.")
            .xalign(0.0)
            .css_classes(["dimmed", "caption"])
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .margin_top(10)
            .margin_bottom(10)
            .margin_start(10)
            .margin_end(10)
            .build();
        content.append(&title);
        content.append(&line);
        content.append(&hint);
        let popover = gtk::Popover::builder().child(&content).has_arrow(false).build();

        let weak = self.this.clone();
        days.connect_value_changed(move |days| {
            if let Some(this) = weak.upgrade() {
                this.try_nudge(task, Kind::Chain, days.value() as i64);
            }
        });
        let confirm = {
            let (days, popover) = (days.downgrade(), popover.downgrade());
            let store = self.call(Self::store_nudge);
            move || {
                if let Some(days) = days.upgrade() {
                    days.update();
                }
                store();
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
            }
        };
        let confirm = Rc::new(confirm);
        days.connect_activate({
            let confirm = confirm.clone();
            move |_| confirm()
        });
        move_it.connect_clicked(move |_| confirm());
        popover.connect_closed({
            let forget = self.call(|this| {
                this.cancel_nudge();
            });
            move |_| forget()
        });
        self.open(&popover, self.at_cursor());
    }
}
