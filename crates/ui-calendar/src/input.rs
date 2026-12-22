//! Pointer and keyboard on the grid.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib};
use model::{Schedule, TaskId, limits};
use ui_kit::Draft;

use crate::canvas::Canvas;
use crate::cursor::{Cursor, On};
use crate::drag::{Change, Kind, describe_drop, refused};
use crate::draw;
use crate::layout::{Day, Grip, Hit, week_of};
use crate::moves;

impl Canvas {
    pub(crate) fn connect_input(&self) {
        let weak = self.downgrade();
        // GTK asks the last one first. The second press begins a drag too, which has to be over with
        // before the double click can say anything.
        let click = gtk::GestureClick::new();
        click.connect_pressed({
            let weak = weak.clone();
            move |_, times, x, y| {
                if let Some(this) = weak.upgrade()
                    && times == 2
                {
                    this.double_click((x, y));
                }
            }
        });
        self.add_controller(click);

        let drag = gtk::GestureDrag::new();
        let pressed: std::rc::Rc<std::cell::Cell<Option<(f64, f64, bool)>>> = Default::default();
        drag.connect_drag_begin({
            let (weak, pressed) = (weak.clone(), pressed.clone());
            move |gesture, x, y| {
                if let Some(this) = weak.upgrade() {
                    this.begin_press();
                    let ctrl = has_ctrl(gesture);
                    pressed.set(Some((x, y, ctrl)));
                    this.press((x, y), ctrl);
                }
            }
        });
        drag.connect_drag_update({
            let (weak, pressed) = (weak.clone(), pressed.clone());
            move |gesture, dx, dy| {
                let (Some(this), Some((x, y, ctrl))) = (weak.upgrade(), pressed.get()) else {
                    return;
                };
                if this.is_let_go() {
                    return;
                }
                let to = (x + dx, y + dy);
                if this.imp().drag.borrow().is_none() {
                    let (from, now) = ((x as i32, y as i32), (to.0 as i32, to.1 as i32));
                    if ctrl || !this.drag_check_threshold(from.0, from.1, now.0, now.1) {
                        return;
                    }
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    if !this.lift((x, y)) {
                        pressed.set(None);
                        return;
                    }
                }
                this.drag_to(Some(to));
            }
        });
        drag.connect_drag_end({
            let (weak, pressed) = (weak.clone(), pressed.clone());
            move |_, dx, dy| {
                let (Some(this), Some((x, y, ctrl))) = (weak.upgrade(), pressed.take()) else {
                    return;
                };
                if this.is_dragging() {
                    this.drag_to(Some((x + dx, y + dy)));
                    this.drop_here();
                } else if !ctrl && !this.is_let_go() {
                    this.click((x, y));
                }
            }
        });
        drag.connect_cancel({
            let (weak, pressed) = (weak.clone(), pressed);
            move |_, _| {
                pressed.set(None);
                if let Some(this) = weak.upgrade() {
                    this.cancel_drag();
                }
            }
        });
        self.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion({
            let weak = weak.clone();
            move |_, x, y| {
                if let Some(this) = weak.upgrade() {
                    this.hover(Some((x, y)));
                }
            }
        });
        motion.connect_leave({
            let weak = weak.clone();
            move |_| {
                if let Some(this) = weak.upgrade() {
                    this.hover(None);
                }
            }
        });
        self.add_controller(motion);

        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let weak = weak.clone();
            move |_, key, _, modifiers| {
                let handled = weak.upgrade().is_some_and(|this| this.key(key, modifiers));
                if handled { glib::Propagation::Stop } else { glib::Propagation::Proceed }
            }
        });
        self.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        for enter in [true, false] {
            let weak = weak.clone();
            let redraw = move |_: &gtk::EventControllerFocus| {
                if let Some(this) = weak.upgrade() {
                    this.queue_draw();
                }
            };
            if enter {
                focus.connect_enter(redraw)
            } else {
                focus.connect_leave(redraw)
            };
        }
        self.add_controller(focus);

        self.connect_query_tooltip(|this, x, y, by_key, tooltip| {
            if by_key || this.is_dragging() {
                return false;
            }
            let plan = this.plan();
            let at = (f64::from(x), f64::from(y));
            let Hit::Bar { span, day, .. } = this.hit(at) else { return false };
            let Some(entry) = plan.entries.get(span) else { return false };
            let mut lines = vec![entry.title.clone(), draw::facts(entry, &plan)];
            if let Some(context) = this.context() {
                let catalog = context.data.catalog();
                let people = entry.people.iter().filter_map(|id| catalog.contacts.get(id));
                let people: Vec<_> = people.map(|contact| contact.name.as_str()).collect();
                lines.extend(Some(people.join(", ")).filter(|people| !people.is_empty()));
            }
            tooltip.set_text(Some(&lines.join("\n")));
            let week = this.week(week_of(day));
            let bar = week.layout.shown.iter().find(|bar| bar.span == span);
            if let Some(bar) = bar {
                let rect = this.grid().bar(week_of(day), bar);
                let [x, y, w, h] = [rect.x, rect.y, rect.width, rect.height].map(|n| n as i32);
                tooltip.set_tip_area(&gdk::Rectangle::new(x, y, w, h));
            }
            true
        });
    }

    pub fn hit(&self, at: (f64, f64)) -> Hit {
        let (grid, plan) = (self.grid(), self.plan());
        let week = self.week(week_of(grid.day_at(at.0, at.1)));
        grid.hit(at, &week.layout, |span| {
            matches!(plan.entries[span].schedule, Schedule::Planned { .. })
        })
    }

    // Pointer

    pub fn hover(&self, at: Option<(f64, f64)>) {
        let imp = self.imp();
        imp.pointer.set(at);
        if imp.drag.borrow().is_some() {
            return;
        }
        let hit = at.map(|at| self.hit(at));
        // The day does not matter, so moving inside a bar draws nothing.
        let key = |hit| match hit {
            Some(Hit::Bar { span, grip, .. }) => Some((span, grip)),
            _ => None,
        };
        if key(imp.hover.replace(hit)) != key(hit) {
            self.queue_draw();
        }
        self.set_cursor_from_name(match hit {
            Some(Hit::Bar { grip: Grip::Start | Grip::Due, .. }) => Some("ew-resize"),
            Some(Hit::More(_)) => Some("pointer"),
            _ => None,
        });
    }

    /// Selects at once, so that the first press already gives an answer.
    fn press(&self, at: (f64, f64), ctrl: bool) {
        self.grab_focus();
        self.forget_note();
        let imp = self.imp();
        imp.range.set(None);
        let (Some(context), hit) = (self.context(), self.hit(at)) else { return };
        let day = match hit {
            Hit::Bar { day, .. } | Hit::More(day) | Hit::Day(day) => day,
        };
        imp.day.set(day);
        imp.on_more.set(false);
        let selection = context.selection.clone();
        if let Hit::Bar { span, .. } = hit {
            let task = self.plan().spans[span].task;
            if ctrl {
                selection.toggle(task);
            } else if !selection.contains(task) {
                selection.select_only(task);
            }
        }
        self.queue_draw();
    }

    /// Brings the keyboard to the task at a point.
    pub fn point_at(&self, at: (f64, f64)) -> Option<TaskId> {
        let Hit::Bar { span, day, .. } = self.hit(at) else { return None };
        self.grab_focus();
        self.forget_note();
        let imp = self.imp();
        imp.range.set(None);
        imp.day.set(day);
        imp.on_more.set(false);
        Some(self.plan().spans[span].task)
    }

    /// The day on which the keyboard finds a task: its own if the task covers that.
    pub fn day_of(&self, task: TaskId) -> Option<Day> {
        let plan = self.plan();
        let span = plan.spans[plan.position(task)?];
        Some(self.imp().day.get().clamp(span.first, span.last))
    }

    /// Pressed and released without moving.
    fn click(&self, at: (f64, f64)) {
        let Some(context) = self.context() else { return };
        let selection = context.selection.clone();
        match self.hit(at) {
            // Of several selected tasks only now the others are let go: it could have been a drag.
            Hit::Bar { span, .. } => selection.select_only(self.plan().spans[span].task),
            Hit::More(day) => self.open_more(day),
            Hit::Day(_) => selection.clear(),
        }
    }

    fn double_click(&self, at: (f64, f64)) {
        let Some(context) = self.context() else { return };
        match self.hit(at) {
            Hit::Bar { span, .. } => context.navigate.open_task(self.plan().spans[span].task),
            Hit::Day(day) => self.new_task(day, day),
            Hit::More(_) => {}
        }
    }

    pub fn open_more(&self, day: Day) {
        self.imp().on_more_opened.emit(&day);
    }

    /// Offers a new task with these dates.
    pub fn new_task(&self, from: Day, to: Day) {
        let (Some(context), plan) = (self.context(), self.plan()) else { return };
        let schedule = plan.calendar.plan(plan.days.date(from), plan.days.date(to), false);
        if let Some(limit) = limits::passed(&schedule) {
            let day = self.grid().day(to);
            self.explain(limit.text(), (day.x + 8.0, day.y + day.height / 2.0));
            return;
        }
        let navigate = context.navigate.clone();
        // Later, because the dialog must not open while an event is still being handled.
        glib::idle_add_local_once(move || {
            navigate.new_task(Draft { schedule: Some(schedule), ..Draft::default() });
        });
    }

    // Keyboard

    fn key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        let held = modifiers & gtk::accelerator_get_default_mod_mask();
        let ctrl = held == gdk::ModifierType::CONTROL_MASK;
        let shift = held == gdk::ModifierType::SHIFT_MASK;
        let both = held == gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
        if !(held.is_empty() || ctrl || shift || both) {
            return false;
        }
        let days: i32 = match key {
            gdk::Key::Left | gdk::Key::KP_Left => -1,
            gdk::Key::Right | gdk::Key::KP_Right => 1,
            gdk::Key::Up | gdk::Key::KP_Up => -7,
            gdk::Key::Down | gdk::Key::KP_Down => 7,
            _ => 0,
        };
        self.forget_note();
        let layout = |week| self.layout(week);
        let cursor = self.cursor();
        match key {
            gdk::Key::Escape if self.is_dragging() => self.cancel_drag(),
            gdk::Key::Escape if self.imp().range.get().is_some() => {
                self.imp().range.set(None);
                self.queue_draw();
            }
            _ if days != 0 && both => {
                if days.abs() == 1 {
                    self.nudge(Nudge::Due(days.into()));
                }
            }
            _ if days.abs() == 1 && ctrl => self.nudge(Nudge::Days(days.into())),
            _ if days != 0 && ctrl => self.nudge(Nudge::Week(days)),
            _ if days != 0 && shift => self.extend(days),
            gdk::Key::Left | gdk::Key::KP_Left | gdk::Key::Right | gdk::Key::KP_Right => {
                self.put(cursor.days(days, layout));
            }
            gdk::Key::Up | gdk::Key::KP_Up => self.put(cursor.up(layout)),
            gdk::Key::Down | gdk::Key::KP_Down => self.put(cursor.down(layout)),
            _ if !held.is_empty() => return false,
            gdk::Key::Home | gdk::Key::KP_Home => {
                let day = crate::layout::first_day(week_of(cursor.day));
                self.put(Cursor { day, on: On::Day });
            }
            gdk::Key::End | gdk::Key::KP_End => {
                let day = crate::layout::first_day(week_of(cursor.day)) + 6;
                self.put(Cursor { day, on: On::Day });
            }
            gdk::Key::Page_Up | gdk::Key::KP_Page_Up => self.turn(-1),
            gdk::Key::Page_Down | gdk::Key::KP_Page_Down => self.turn(1),
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => self.activate_cursor(),
            _ => return false,
        }
        true
    }

    /// Moves the keyboard cursor, and with it the selection.
    pub fn put(&self, cursor: Cursor) {
        let imp = self.imp();
        let Some(context) = self.context() else { return };
        imp.range.set(None);
        imp.day.set(cursor.day);
        imp.on_more.set(cursor.on == On::More);
        match cursor.on {
            On::Span(at) => context.selection.select_only(self.plan().spans[at].task),
            On::Day | On::More => context.selection.clear(),
        }
        self.reveal(cursor.day);
        self.queue_draw();
        self.say_cursor();
    }

    fn activate_cursor(&self) {
        let Some(context) = self.context() else { return };
        match (self.cursor().on, self.range()) {
            (_, Some((from, to))) => self.new_task(from, to),
            (On::Span(at), None) => context.navigate.open_task(self.plan().spans[at].task),
            (On::More, None) => self.open_more(self.imp().day.get()),
            (On::Day, None) => self.new_task(self.imp().day.get(), self.imp().day.get()),
        }
    }

    /// Selects more or fewer days, the keyboard's way of dragging over them.
    fn extend(&self, days: i32) {
        let imp = self.imp();
        let from = imp.range.get().unwrap_or(imp.day.get());
        let to = (imp.day.get() + days).max(0);
        self.put(Cursor { day: to, on: On::Day });
        imp.range.set(Some(from));
    }

    /// Changes the dates of the selected tasks by a fixed amount.
    pub fn nudge(&self, nudge: Nudge) {
        let (Some(context), plan) = (self.context(), self.plan()) else { return };
        let calendar = &plan.calendar;
        let selected = context.selection.ids().into_iter().filter_map(|task| plan.position(task));
        let mut changes = Vec::new();
        for at in selected {
            let before = plan.entries[at].schedule;
            let to = match nudge {
                Nudge::Days(days) => calendar.move_by(before, days),
                Nudge::Due(days) => moves::due_by(calendar, before, days),
                Nudge::Week(days) => {
                    let first = before.start().or(before.due());
                    let Some(first) = first else { continue };
                    calendar.move_to(before, model::calendar::add_days(first, days.into()))
                }
            };
            if to != before {
                changes.push(Change { task: plan.spans[at].task, to });
            }
        }
        if let Some(limit) = refused(&changes) {
            let bar = context.selection.cursor().and_then(|task| self.anchor(task));
            let at = bar.map_or((8.0, 40.0), |bar| (bar.x().into(), bar.y().into()));
            self.explain(limit.text(), at);
            return;
        }
        let grip = if matches!(nudge, Nudge::Due(_)) { Grip::Due } else { Grip::Body };
        let Some((done, batch)) = describe_drop(Kind::Bar(grip), &changes, &plan) else { return };
        // The cursor follows the task it is on.
        let cursor = context.selection.cursor();
        let change = changes.iter().find(|change| Some(change.task) == cursor);
        if let Some((first, last)) = change.and_then(|change| change.to.span()) {
            let (first, last) = (plan.days.number(first), plan.days.number(last));
            self.imp().day.set(if grip == Grip::Due { last } else { first });
            self.reveal(self.imp().day.get());
        }
        ui_kit::announce(self, &done);
        self.submit(done, batch);
    }
}

/// Date changes from the keyboard.
#[derive(Clone, Copy, Debug)]
pub enum Nudge {
    /// Working days.
    Days(i64),
    Due(i64),
    /// Calendar days, seven at a time.
    Week(i32),
}

fn has_ctrl(gesture: &gtk::GestureDrag) -> bool {
    gesture.current_event_state().contains(gdk::ModifierType::CONTROL_MASK)
}
