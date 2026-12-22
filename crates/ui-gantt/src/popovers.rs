//! Menus and small forms that open on the chart.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Edit, EditBatch, LinkId, LinkKind, MINUTES_PER_DAY, TaskId};
use timeline::{End, Hit, Point, check_link, describe_link, lag_text};
use ui_kit::{
    Choice, Mark, Pick, describe, fit_narrow, focus_after, picker, pop_at, read_lag, task_menu,
};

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

/// What only this view has in its menu on tasks.
const LINKS: [(&str, &str); 4] = [
    ("Link to a task that waits…", "view.link-to"),
    ("Link to a task before…", "view.link-from"),
    ("Change or remove a link…", "view.edit-links"),
    ("Move with linked tasks…", "view.move-chain"),
];

/// Folders cannot be changed here, only opened and closed.
fn folder_menu() -> gtk::Popover {
    let menu = gio::Menu::new();
    menu.append(Some("Expand all"), Some("view.expand-all"));
    menu.append(Some("Collapse all"), Some("view.collapse-all"));
    let popover = gtk::PopoverMenu::from_model(Some(&menu));
    popover.set_has_arrow(false);
    popover.upcast()
}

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
        focus_after(popover, &self.canvas, back);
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
        let popover = if self.context.selection.cursor().is_some() {
            task_menu(&[&LINKS])
        } else {
            folder_menu()
        };
        self.open(&popover, Some(at));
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
        let (kinds, kind) = kind_choice(link.kind);

        let (lag, hint) = lag_field(link.lag);
        let shown = lag.text();
        let lag_row = adw::WrapBox::builder().child_spacing(8).line_spacing(8).build();
        lag_row.append(&lag);
        lag_row.append(&gtk::Label::new(Some("of work between")));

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
        content.append(&kinds);
        content.append(&lag_row);
        content.append(&hint);
        content.append(&remove);
        let popover = gtk::Popover::builder().child(&fit_narrow(&content)).has_arrow(false).build();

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
        // The text inside also tells of the first Enter, which the field keeps for itself.
        if let Some(text) = lag.delegate().and_downcast::<gtk::Text>() {
            let (popover, lag) = (popover.downgrade(), lag.downgrade());
            text.connect_activate(move |_| {
                let understood = lag.upgrade().is_some_and(|lag| typed_lag(&lag).is_some());
                if let Some(popover) = popover.upgrade().filter(|_| understood) {
                    popover.popdown();
                }
            });
        }
        let weak = self.this.clone();
        popover.connect_closed(move |_| {
            let Some(this) = weak.upgrade() else { return };
            // Somebody else may have changed or removed the link meanwhile. Only what was changed
            // here is taken from the form.
            let current = this.chart.borrow().plan.link(id).copied();
            if let Some(current) = current.filter(|_| keep.get()) {
                let kind = if kind.get() == link.kind { current.kind } else { kind.get() };
                // The text also counts if it was not confirmed with Enter.
                let typed = if lag.text() == shown { Some(current.lag) } else { typed_lag(&lag) };
                let minutes = typed.unwrap_or(current.lag);
                if typed.is_none() {
                    let text = lag.text();
                    this.explain(vec![
                        format!("The lag stays: “{text}” is not a time"),
                        LAG.into(),
                    ]);
                }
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

    // ---- By a number of days ----

    /// Asks how far to move the selected tasks, for a chain with everything that is linked to
    /// them, and shows the result while the number is typed.
    pub fn ask_days(&self, kind: Kind) {
        let Some(movers) = self.movers(kind) else { return };
        self.finish_nudge();
        if !self.try_nudge(movers.clone(), 1) {
            return;
        }
        let days = gtk::SpinButton::with_range(-(MOST_DAYS as f64), MOST_DAYS as f64, 1.0);
        days.set_value(1.0);
        describe::set_label(&days, "Working days to move by");
        days.set_widget_name("chain-days");
        let move_it =
            gtk::Button::builder().label("Move").css_classes(["suggested-action"]).build();
        move_it.set_widget_name("chain-move");
        let line = adw::WrapBox::builder().child_spacing(8).line_spacing(8).build();
        line.append(&days);
        line.append(&gtk::Label::new(Some("working days")));
        line.append(&move_it);
        let (tasks, them) = match movers.count() {
            1 => ("the task".to_owned(), "it"),
            count => (format!("{count} tasks"), "them"),
        };
        let title = match kind {
            Kind::Chain => format!("Move {tasks} and everything linked to {them}"),
            Kind::Move | Kind::Due => format!("Move {tasks}"),
        };
        let title = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build();
        let hint = gtk::Label::builder()
            .label(format!("A negative number moves {them} earlier."))
            .xalign(0.0)
            .wrap(true)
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
        let popover = gtk::Popover::builder().child(&fit_narrow(&content)).has_arrow(false).build();

        let weak = self.this.clone();
        let show = Rc::new(move |days: i64| {
            if let Some(this) = weak.upgrade() {
                this.try_nudge(movers.clone(), days);
            }
        });
        days.connect_value_changed({
            let show = show.clone();
            move |days| show(days.value() as i64)
        });
        // The value only follows the text when the field is left, but the bars follow every key.
        days.connect_changed({
            let show = show.clone();
            move |days| {
                let typed = days.text().trim().parse().ok();
                if let Some(typed) = typed.filter(|typed| (-MOST_DAYS..=MOST_DAYS).contains(typed))
                {
                    show(typed);
                }
            }
        });
        let confirm = {
            let (days, popover) = (days.downgrade(), popover.downgrade());
            let store = self.call(Self::store_nudge);
            move || {
                if let Some(days) = days.upgrade() {
                    days.update();
                    show(days.value() as i64);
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

/// A button for each kind of link, as in the task's details, and what is chosen. Not a drop-down,
/// which shows long texts in one line only.
fn kind_choice(now: LinkKind) -> (gtk::Box, Rc<Cell<LinkKind>>) {
    let chosen = Rc::new(Cell::new(now));
    let kinds = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .accessible_role(gtk::AccessibleRole::RadioGroup)
        .build();
    describe::set_label(&kinds, "Kind of link");
    let mut first: Option<gtk::CheckButton> = None;
    for (kind, name) in KINDS {
        let label = gtk::Label::builder().label(name).xalign(0.0).wrap(true).build();
        let button = gtk::CheckButton::builder().child(&label).active(kind == now).build();
        button.set_widget_name(match kind {
            LinkKind::FinishToStart => "finish-to-start",
            LinkKind::StartToStart => "start-to-start",
            LinkKind::FinishToFinish => "finish-to-finish",
            LinkKind::StartToFinish => "start-to-finish",
        });
        describe::set_label(&button, name);
        button.set_group(first.as_ref());
        first.get_or_insert_with(|| button.clone());
        let chosen = chosen.clone();
        button.connect_toggled(move |button| {
            if button.is_active() {
                chosen.set(kind);
            }
        });
        kinds.append(&button);
    }
    (kinds, chosen)
}

/// The most working days that a form moves by.
const MOST_DAYS: i64 = 999;

/// What can be typed as a lag.
const LAG: &str = "Type 2 d, 1.5 d or 4 h, or −1 d to overlap";
/// In working days.
const LONGEST_LAG: f64 = 999.0;

fn typed_lag(field: &gtk::SpinButton) -> Option<i64> {
    let minutes = read_lag(&field.text()).ok()?;
    let longest = LONGEST_LAG as i64 * MINUTES_PER_DAY;
    (-longest..=longest).contains(&minutes).then_some(minutes)
}

/// A field for a lag, whose buttons step by days, and a line that says what can be typed.
fn lag_field(minutes: i64) -> (gtk::SpinButton, gtk::Label) {
    let field = gtk::SpinButton::with_range(-LONGEST_LAG, LONGEST_LAG, 1.0);
    // Otherwise GTK would replace what it cannot read by some number.
    field.set_update_policy(gtk::SpinButtonUpdatePolicy::IfValid);
    field.set_hexpand(true);
    field.set_width_chars(9);
    field.set_numeric(false); // Units are letters.
    field.connect_input(|field| {
        Some(typed_lag(field).map(|minutes| minutes as f64 / MINUTES_PER_DAY as f64).ok_or(()))
    });
    let last = Cell::new(None);
    field.connect_output(move |field| {
        let minutes = (field.value() * MINUTES_PER_DAY as f64).round() as i64;
        let same = last.replace(Some(minutes)) == Some(minutes);
        let text = lag_text(minutes);
        // Text that is not understood stays to be corrected, until a button changes the number.
        if field.text() != text && !(same && typed_lag(field).is_none()) {
            field.set_text(&text);
        }
        glib::Propagation::Stop
    });
    field.set_value(minutes as f64 / MINUTES_PER_DAY as f64);
    field.update();
    describe::set_label(&field, "Working time between them");
    field.set_widget_name("link-lag");

    let hint = gtk::Label::builder()
        .label(LAG)
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(36)
        .css_classes(["dimmed", "caption"])
        .build();
    let below = hint.downgrade();
    field.connect_changed(move |field| {
        let wrong = typed_lag(field).is_none();
        let Some(hint) = below.upgrade() else { return };
        if wrong {
            field.add_css_class("error");
            hint.set_css_classes(&["error", "caption"]);
        } else {
            field.remove_css_class("error");
            hint.set_css_classes(&["dimmed", "caption"]);
        }
        let state = if wrong {
            gtk::AccessibleInvalidState::True
        } else {
            gtk::AccessibleInvalidState::False
        };
        field.update_state(&[gtk::accessible::State::Invalid(state)]);
    });
    (field, hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_lag_is_shown_in_a_form_that_can_be_typed() {
        let cases = [
            ("1.5 d", "1.5 d"),
            ("4h", "4 h"),
            ("0.5", "4 h"),
            ("2", "2 d"),
            ("−1 d", "−1 d"),
            ("-2 h", "−2 h"),
            ("+1d 2h", "1.25 d"),
            ("1d 1h", "1 d 1 h"),
            ("100 min", "1 h 40 min"),
            ("", "0 d"),
        ];
        for (typed, shown) in cases {
            let minutes = read_lag(typed).expect(typed);
            assert_eq!(lag_text(minutes), shown);
            assert_eq!(read_lag(shown), Ok(minutes), "{shown}");
        }
    }
}
