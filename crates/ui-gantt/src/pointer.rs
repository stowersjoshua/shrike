//! The mouse, the touchpad and touch.

use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::TaskId;
use timeline::{Hit, Input, Item, Point, Reaction, hit_test};

use crate::canvas::Layer;
use crate::chart::Zone;
use crate::view::Gantt;

/// What the primary button holds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Press {
    #[default]
    None,
    /// The line between list and timeline; keeps the distance to it.
    Split(f64),
    /// `timeline` follows it.
    Timeline { keys: gdk::ModifierType },
    /// Nothing that can be dragged: the timeline itself moves once the pointer does.
    Pan { keys: gdk::ModifierType, last: Point, moving: bool },
}

/// Movement that turns a click into a pan.
const PAN: f64 = 5.0;

const SHIFT: gdk::ModifierType = gdk::ModifierType::SHIFT_MASK;
const CONTROL: gdk::ModifierType = gdk::ModifierType::CONTROL_MASK;

impl Gantt {
    pub fn connect_pointer(&self) {
        let motion = gtk::EventControllerMotion::new();
        let weak = self.this.clone();
        let moved = move |motion: &gtk::EventControllerMotion, x: f64, y: f64| {
            if let Some(this) = weak.upgrade() {
                this.moved(x, y, motion.current_event_state());
            }
        };
        motion.connect_enter(moved.clone());
        motion.connect_motion(moved);
        let left = self.call(Self::left);
        motion.connect_leave(move |_| left());
        self.canvas.add_controller(motion);

        let drag = gtk::GestureDrag::builder().button(gdk::BUTTON_PRIMARY).build();
        let weak = self.this.clone();
        drag.connect_drag_begin(move |gesture, x, y| {
            let Some(this) = weak.upgrade() else { return };
            let touch = gesture
                .device()
                .is_some_and(|device| device.source() == gdk::InputSource::Touchscreen);
            this.pressed(x, y, gesture.current_event_state());
            if touch {
                // A finger scrolls, except on something that it can drag.
                let holds = matches!(this.press.get(), Press::Timeline { .. } | Press::Split(_));
                if holds {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                } else if matches!(this.press.get(), Press::Pan { .. }) {
                    this.act(Input::Leave);
                }
            }
        });
        let weak = self.this.clone();
        drag.connect_drag_update(move |gesture, dx, dy| {
            if let (Some(this), Some((x, y))) = (weak.upgrade(), gesture.start_point()) {
                this.moved(x + dx, y + dy, gesture.current_event_state());
            }
        });
        let weak = self.this.clone();
        drag.connect_drag_end(move |gesture, dx, dy| {
            if let (Some(this), Some((x, y))) = (weak.upgrade(), gesture.start_point()) {
                this.released(x + dx, y + dy, gesture.current_event_state());
            }
        });
        let weak = self.this.clone();
        drag.connect_cancel(move |_, _| {
            if let Some(this) = weak.upgrade() {
                // Something else took over, such as scrolling with a finger.
                this.act(Input::Escape);
                let at = this.marks.borrow().pointer.unwrap_or_default();
                this.press.set(Press::None);
                let at = this.chart.borrow().to_timeline(at.x, at.y);
                this.act(Input::Release { at, shift: false });
            }
        });
        self.canvas.add_controller(drag);

        let double = gtk::GestureClick::builder().button(gdk::BUTTON_PRIMARY).build();
        let weak = self.this.clone();
        double.connect_pressed(move |_, presses, x, y| {
            if let (Some(this), 2) = (weak.upgrade(), presses) {
                if this.has_just_followed(x, y) {
                    return;
                }
                let item = this.item_at(x, y);
                this.open_item(item);
            }
        });
        self.canvas.add_controller(double);

        let menu = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = self.this.clone();
        menu.connect_pressed(move |gesture, _, x, y| {
            if let Some(this) = weak.upgrade() {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                this.menu_at(x, y);
            }
        });
        self.canvas.add_controller(menu);

        self.connect_zoom();
        self.connect_tooltip();
    }

    fn connect_zoom(&self) {
        let wheel = gtk::EventControllerScroll::builder()
            .flags(gtk::EventControllerScrollFlags::VERTICAL)
            // Before the scrolled window takes it.
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        let weak = self.this.clone();
        wheel.connect_scroll(move |wheel, _, dy| {
            let Some(this) = weak.upgrade() else { return glib::Propagation::Proceed };
            if !wheel.current_event_state().contains(CONTROL) {
                return glib::Propagation::Proceed;
            }
            let steps = match wheel.unit() {
                gdk::ScrollUnit::Wheel => dy,
                _ => dy / 40.0, // Pixels of a touchpad.
            };
            this.zoom_by(1.25_f64.powf(-steps), this.zoom_center());
            glib::Propagation::Stop
        });
        self.scroller.add_controller(wheel);

        let pinch = gtk::GestureZoom::new();
        let start = std::rc::Rc::new(std::cell::Cell::new(1.0));
        pinch.connect_begin({
            let (weak, start) = (self.this.clone(), start.clone());
            move |_, _| {
                if let Some(this) = weak.upgrade() {
                    start.set(this.chart.borrow().scale.pixels_per_day());
                }
            }
        });
        let weak = self.this.clone();
        pinch.connect_scale_changed(move |pinch, scale| {
            let Some(this) = weak.upgrade() else { return };
            let split = this.chart.borrow().frame.split;
            let x = pinch.bounding_box_center().map_or(this.zoom_center(), |(x, _)| x - split);
            let now = this.chart.borrow().scale.pixels_per_day();
            this.zoom_by(start.get() * scale / now, x.max(0.0));
        });
        self.canvas.add_controller(pinch);
    }

    /// Where the timeline stays put while it is zoomed.
    pub fn zoom_center(&self) -> f64 {
        let chart = self.chart.borrow();
        let (width, _) = chart.frame.view();
        let pointer = self.marks.borrow().pointer.map(|at| at.x - chart.frame.split);
        pointer.filter(|x| (0.0..width).contains(x)).unwrap_or(width / 2.0)
    }

    fn connect_tooltip(&self) {
        self.canvas.set_has_tooltip(true);
        let weak = self.this.clone();
        self.canvas.connect_query_tooltip(move |_, x, y, keyboard, tooltip| {
            let Some(this) = weak.upgrade().filter(|_| !keyboard) else { return false };
            let text = this.tooltip_at(x.into(), y.into());
            tooltip.set_text(text.as_deref());
            text.is_some()
        });
    }

    fn tooltip_at(&self, x: f64, y: f64) -> Option<String> {
        if self.press.get() != Press::None || self.nudge.borrow().is_some() {
            return None;
        }
        let chart = self.chart.borrow();
        match chart.zone(x, y) {
            Zone::List => {
                let row = chart.row(chart.row_at(y)?)?;
                Some(chart.title(row.item).to_owned())
            }
            Zone::Timeline => match chart.interaction.hover()? {
                Hit::Link(link) => {
                    let link = chart.plan.link(link)?;
                    Some(timeline::describe_link(&chart.plan, link))
                }
                Hit::Bar { row, .. } | Hit::Edge { row, .. } => self.bar_text(&chart, row),
                Hit::Signpost { row, .. } => {
                    Some(format!("{}\nClick to go there", self.bar_text(&chart, row)?))
                }
                Hit::Handle { .. } => Some("Drag to another bar to link the tasks".into()),
                Hit::Row(_) | Hit::Empty => None,
            },
            Zone::Split | Zone::ListHeader | Zone::Dates => None,
        }
    }

    fn bar_text(&self, chart: &crate::chart::Chart, at: usize) -> Option<String> {
        let row = chart.row(at)?;
        let Some(task) = chart.task_of(at) else {
            let (first, last) = chart.span_of(row)?;
            let days = ui_kit::format::date_span(first, last, chart.today);
            return Some(format!("{}\n{days}", chart.title(row.item)));
        };
        let mut lines = vec![task.title.clone()];
        lines.push(ui_kit::format::schedule(&task.schedule, chart.today));
        let catalog = chart.plan.catalog();
        lines.extend(catalog.statuses.get(&task.status).map(|status| status.name.clone()));
        let people = task.assignees.iter().filter_map(|id| catalog.contacts.get(id));
        let people: Vec<_> = people.map(|person| person.name.as_str()).collect();
        if !people.is_empty() {
            lines.push(people.join(", "));
        }
        let float = chart.critical().and_then(|path| path.float(task.id));
        lines.extend(float.map(|float| match float.total {
            ..=0 => "On the critical path".into(),
            total => format!("Can slip by {}", timeline::duration(total)),
        }));
        Some(lines.join("\n"))
    }

    // ---- Events ----

    /// The second click of a double click on a pointer to a bar. The first one did it all, and the
    /// chart is on its way.
    fn has_just_followed(&self, x: f64, y: f64) -> bool {
        let time = self.canvas.settings().gtk_double_click_time();
        let time = Duration::from_millis(u64::from(time.unsigned_abs()));
        self.followed
            .get()
            .is_some_and(|(at, when)| (at.x - x).hypot(at.y - y) < PAN && when.elapsed() < time)
    }

    pub fn pressed(&self, x: f64, y: f64, keys: gdk::ModifierType) {
        if self.has_just_followed(x, y) {
            self.press.set(Press::None);
            return;
        }
        self.finish_nudge();
        self.stop_animation();
        self.canvas.grab_focus();
        self.by_key.set(false);
        self.clear_note();
        self.marks.borrow_mut().pointer = Some(Point { x, y });
        let zone = self.chart.borrow().zone(x, y);
        let press = match zone {
            Zone::Split => Press::Split(self.chart.borrow().frame.split - x),
            Zone::List => {
                self.press_list(x, y, keys);
                Press::None
            }
            Zone::ListHeader | Zone::Dates => Press::None,
            Zone::Timeline => {
                let at = self.chart.borrow().to_timeline(x, y);
                self.act(Input::Press { at, shift: keys.contains(SHIFT) });
                if self.can_drag(at) {
                    Press::Timeline { keys }
                } else {
                    Press::Pan { keys, last: Point { x, y }, moving: false }
                }
            }
        };
        self.press.set(press);
    }

    fn can_drag(&self, at: Point) -> bool {
        let chart = self.chart.borrow();
        let hit = hit_test(&chart.live(), &chart.rows, chart.view(), &chart.metrics, at);
        match hit {
            Hit::Handle { .. } | Hit::Edge { .. } | Hit::Bar { item: Item::Task(_), .. } => true,
            Hit::Row(row) => chart.task_of(row).is_some_and(|task| task.schedule.span().is_none()),
            Hit::Bar { .. } | Hit::Link(_) | Hit::Signpost { .. } | Hit::Empty => false,
        }
    }

    pub fn moved(&self, x: f64, y: f64, keys: gdk::ModifierType) {
        self.marks.borrow_mut().pointer = Some(Point { x, y });
        match self.press.get() {
            Press::Split(distance) => self.set_split(x + distance),
            Press::Pan { keys, last, moving } => {
                if moving || (x - last.x).hypot(y - last.y) >= PAN {
                    self.pan(x - last.x, y - last.y);
                    self.press.set(Press::Pan { keys, last: Point { x, y }, moving: true });
                }
            }
            Press::Timeline { .. } | Press::None => {
                let zone = self.chart.borrow().zone(x, y);
                if zone == Zone::Timeline || self.press.get() != Press::None {
                    let at = self.chart.borrow().to_timeline(x, y);
                    self.act(Input::Motion { at, shift: keys.contains(SHIFT) });
                    self.scroll_at_edges();
                    if self.chart.borrow().interaction.is_dragging() {
                        // The dates stay beside the pointer, also while the bar rests on a day.
                        self.canvas.redraw(&[Layer::Front]);
                    }
                } else {
                    self.act(Input::Leave);
                }
            }
        }
        self.hover_row();
        self.show_cursor();
    }

    pub fn released(&self, x: f64, y: f64, state: gdk::ModifierType) {
        let press = self.press.replace(Press::None);
        let at = self.chart.borrow().to_timeline(x, y);
        let shift = state.contains(SHIFT);
        match press {
            Press::Timeline { keys } => {
                let clicked = self.act(Input::Release { at, shift }).clicked;
                self.clicked(clicked, keys);
            }
            Press::Pan { keys, moving, .. } => {
                let clicked = self.act(Input::Release { at, shift }).clicked;
                if !moving {
                    self.clicked(clicked, keys);
                }
            }
            Press::Split(_) | Press::None => {}
        }
        self.hover_row();
        self.show_cursor();
    }

    pub fn left(&self) {
        if self.press.get() == Press::None {
            self.marks.borrow_mut().pointer = None;
        }
        self.act(Input::Leave);
        self.hover_row();
    }

    /// Shift was pressed or released while the pointer rests.
    pub fn shift_changed(&self, shift: bool) {
        let pointer = self.marks.borrow().pointer;
        if let (Press::Timeline { .. }, Some(at)) = (self.press.get(), pointer) {
            let at = self.chart.borrow().to_timeline(at.x, at.y);
            self.act(Input::Motion { at, shift });
        }
    }

    /// Hands input to `timeline` and does what it answers.
    pub fn act(&self, input: Input) -> Reaction {
        let (mut reaction, signposts_changed) = {
            let marks = self.marks.borrow();
            let mut chart = self.chart.borrow_mut();
            let signposts = |chart: &crate::chart::Chart| {
                let hover = chart.interaction.hover();
                let hovered = hover.filter(|hit| matches!(hit, Hit::Signpost { .. }));
                (hovered, chart.interaction.is_dragging())
            };
            let before = signposts(&chart);
            let reaction = chart.handle(input, &marks.selected);
            (reaction, signposts(&chart) != before)
        };
        if signposts_changed {
            self.canvas.redraw(&[Layer::Signposts]);
        }
        if let (Some(_), Some(done)) = (reaction.edits.take(), reaction.done.take()) {
            self.commit(done, true);
        }
        if let Some(refusal) = reaction.refused {
            let text = refusal.message(&self.chart.borrow().plan);
            self.explain(vec![text]);
        }
        if reaction.redraw || reaction.canceled {
            self.canvas.redraw(&[Layer::Front]);
        }
        reaction
    }

    /// Escape during a drag. True if there was one.
    pub fn cancel_drag(&self) -> bool {
        let canceled = self.act(Input::Escape).canceled;
        if canceled {
            self.say("Nothing was changed");
            self.show_cursor();
        }
        canceled
    }

    fn pan(&self, dx: f64, dy: f64) {
        let scale = {
            let mut chart = self.chart.borrow_mut();
            let scroll = chart.scroll - dy;
            chart.set_scroll(scroll);
            chart.clamp_scroll();
            chart.scale.scroll_by(-dx)
        };
        self.place(Some(scale));
    }

    /// While something is dragged near an edge, the timeline moves on by itself.
    fn scroll_at_edges(&self) {
        if !self.chart.borrow().interaction.is_dragging() || self.ticking.replace(true) {
            return;
        }
        let weak = self.this.clone();
        let last = std::cell::Cell::new(None::<i64>);
        self.canvas.add_tick_callback(move |_, clock| {
            let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
            if !this.chart.borrow().interaction.is_dragging() {
                this.ticking.set(false);
                return glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            let elapsed = now - last.replace(Some(now)).unwrap_or(now);
            let elapsed = Duration::from_micros(elapsed.unsigned_abs());
            let step = this.chart.borrow().edge_scroll(elapsed);
            if let Some(step) = step {
                this.pan(-step.x, -step.y);
                this.act(Input::Refresh);
            }
            glib::ControlFlow::Continue
        });
    }

    pub fn hover_row(&self) {
        let pointer = self.marks.borrow().pointer;
        let row = {
            let chart = self.chart.borrow();
            let still = !chart.interaction.is_dragging();
            pointer.filter(|_| still).and_then(|at| chart.row_at(at.y))
        };
        let changed = self.marks.borrow().hover_row != row;
        if changed {
            self.marks.borrow_mut().hover_row = row;
            self.canvas.redraw(&[Layer::Tint, Layer::Front]);
        }
    }

    fn show_cursor(&self) {
        let pointer = self.marks.borrow().pointer;
        let name = {
            let chart = self.chart.borrow();
            let zone = pointer.map(|at| chart.zone(at.x, at.y));
            match self.press.get() {
                Press::Split(_) => "col-resize",
                Press::Pan { moving: true, .. } => "grabbing",
                Press::Timeline { .. } => chart.interaction.cursor().name(),
                _ => match zone {
                    Some(Zone::Split) => "col-resize",
                    Some(Zone::Timeline) => chart.interaction.cursor().name(),
                    _ => "default",
                },
            }
        };
        if self.cursor_name.replace(name) != name {
            self.canvas.set_cursor_from_name(Some(name));
        }
    }

    fn clear_note(&self) {
        let timer = self.note_timer.take();
        if let Some(timer) = timer {
            timer.remove();
        }
        let had = self.marks.borrow_mut().note.take().is_some();
        if had {
            self.canvas.redraw(&[Layer::Front]);
        }
    }

    // ---- Clicks ----

    fn press_list(&self, x: f64, y: f64, keys: gdk::ModifierType) {
        let (at, on_expander, collapsed) = {
            let chart = self.chart.borrow();
            let Some(at) = chart.row_at(y) else { return };
            let Some(row) = chart.row(at) else { return };
            (at, chart.on_expander(row, x), row.collapsed)
        };
        if on_expander {
            self.fold(at, !collapsed);
        } else {
            self.select_row(at, keys);
        }
    }

    fn clicked(&self, hit: Option<Hit>, keys: gdk::ModifierType) {
        let Some(hit) = hit else { return };
        let link = match hit {
            Hit::Link(link) => Some(link),
            _ => None,
        };
        let pointer = {
            let mut marks = self.marks.borrow_mut();
            marks.link = link;
            marks.pointer
        };
        self.canvas.redraw(&[Layer::Front]);
        match (hit, hit.row()) {
            (Hit::Link(link), _) => self.edit_link(link, pointer),
            // Like the triangle of a row, it changes what is on screen and not what is selected.
            (Hit::Signpost { row, .. }, _) => {
                self.followed.set(pointer.map(|at| (at, Instant::now())));
                self.show_bar(row);
            }
            (_, Some(row)) => self.select_row(row, keys),
            _ => {
                self.marks.borrow_mut().cursor = None;
                self.choose(Vec::new(), None);
            }
        }
    }

    /// Selects a row the way lists do: Control adds or removes it, Shift selects from the row
    /// that was chosen last without it. Folders cannot be selected, only passed.
    pub fn select_row(&self, at: usize, keys: gdk::ModifierType) {
        let (row, task) = {
            let chart = self.chart.borrow();
            let Some(row) = chart.row(at) else { return };
            (row.id, row.task())
        };
        let from = {
            let mut marks = self.marks.borrow_mut();
            let before = marks.cursor.replace(row);
            if keys.contains(SHIFT) {
                marks.range_from = marks.range_from.or(before);
            } else {
                marks.range_from = Some(row);
            }
            marks.range_from
        };
        let ids = if keys.contains(SHIFT) {
            self.tasks_between(from, at)
        } else if keys.contains(CONTROL) {
            let mut ids = self.context.selection.ids();
            match ids.iter().position(|id| Some(*id) == task) {
                Some(at) => {
                    ids.remove(at);
                }
                None => ids.extend(task),
            }
            ids
        } else {
            task.into_iter().collect()
        };
        self.choose(ids, task);
    }

    /// The tasks from one row to another.
    fn tasks_between(&self, from: Option<timeline::RowId>, to: usize) -> Vec<TaskId> {
        let chart = self.chart.borrow();
        let from = from.and_then(|id| chart.rows.position(id)).unwrap_or(to);
        let mut ids = Vec::new();
        let rows = chart.rows.as_slice().get(from.min(to)..=from.max(to)).unwrap_or_default();
        for task in rows.iter().filter_map(timeline::Row::task) {
            if !ids.contains(&task) {
                ids.push(task);
            }
        }
        ids
    }

    /// The task or folder whose row in the list, or whose bar, is here.
    fn item_at(&self, x: f64, y: f64) -> Option<Item> {
        let chart = self.chart.borrow();
        let at = chart.row_at(y)?;
        match chart.zone(x, y) {
            Zone::List => {
                let row = chart.row(at)?;
                (!chart.on_expander(row, x)).then_some(row.item)
            }
            Zone::Timeline => match chart.interaction.hover()? {
                Hit::Bar { .. } | Hit::Edge { .. } => chart.row(at).map(|row| row.item),
                _ => None,
            },
            _ => None,
        }
    }
}
