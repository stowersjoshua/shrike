//! The grid with its title, the list beside it, and the connection to the application.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use model::{Property, Scope, TaskId, query};
use serde::{Deserialize, Serialize};
use ui_kit::{
    Command, Load, Position, TasksChange, View, ViewContext, ViewKind, chip_button, describe,
    first_weekday, icon_button, load_failed, max_width, pop_at,
};

use crate::canvas::{Canvas, Mode};
use crate::commands;
use crate::layout::{Day, Days, first_day};
use crate::month_picker::MonthPicker;
use crate::plan::Plan;
use crate::side::{Side, day_popover};

/// Below this width the list of tasks without dates is under the grid instead of beside it.
const NARROW: f64 = 700.0;
/// Remembers whether months or weeks were shown last.
const LOCAL_KEY: &str = "calendar/mode";

/// What a saved view keeps of the calendar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Arrangement {
    mode: Mode,
    /// Whether the list of tasks without dates is open. `None` if that depends on the space.
    undated: Option<bool>,
}

#[derive(Debug)]
pub struct Calendar {
    pub context: ViewContext,
    root: adw::BreakpointBin,
    pages: gtk::Stack,
    failure: adw::Bin,
    body: gtk::Box,
    pub title: gtk::MenuButton,
    months: MonthPicker,
    pub canvas: Canvas,
    hint: gtk::Label,
    pub side: Rc<Side>,
    tools: Vec<gtk::Widget>,
    mode_buttons: [gtk::ToggleButton; 2],
    undated_toggle: gtk::ToggleButton,
    undated_count: gtk::Label,
    days: Days,
    visible: Cell<bool>,
    stale: Cell<bool>,
    narrow: Cell<bool>,
    /// Whether the user wants the list; until they say so it depends on the space.
    wants_side: Cell<Option<bool>>,
    /// The remembered mode was read, or something newer came first.
    mode_known: Cell<bool>,
    /// Set while widgets are brought up to date, so that this is not taken for a click.
    updating: Cell<bool>,
    shown_title: RefCell<String>,
}

pub fn new(context: ViewContext) -> Rc<dyn View> {
    thread_local! {
        static STYLED: Cell<bool> = const { Cell::new(false) };
    }
    if !STYLED.replace(true) {
        ui_kit::add_style(include_str!("style.css"));
    }
    let days = Days::starting_on(first_weekday());
    let canvas = Canvas::new(&context, days);
    let side = Side::new(&context, &canvas);

    let title = gtk::MenuButton::builder().css_classes(["flat"]).label(" ").build();
    title.set_widget_name("calendar-title");
    title.set_always_show_arrow(true);
    let back = icon_button("go-previous-symbolic", "Previous");
    back.set_widget_name("calendar-previous");
    let forward = icon_button("go-next-symbolic", "Next");
    forward.set_widget_name("calendar-next");
    let head = gtk::Box::builder().spacing(2).css_classes(["calendar-head"]).build();
    head.append(&title);
    head.append(&back);
    head.append(&forward);
    let weekdays = gtk::Box::builder().homogeneous(true).css_classes(["calendar-weekdays"]).build();
    for day in first_day(5_000)..first_day(5_001) {
        let name = days.date(day).strftime("%a").to_string();
        let label = gtk::Label::builder().label(name).xalign(0.0).build();
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        weekdays.append(&label);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&canvas)
        .hscrollbar_policy(gtk::PolicyType::Never)
        // A scroll bar over three hundred years would say nothing.
        .vscrollbar_policy(gtk::PolicyType::External)
        .vexpand(true)
        .hexpand(true)
        .build();
    let hint = gtk::Label::builder()
        .css_classes(["calendar-hint"])
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .wrap(true)
        .can_target(false)
        .visible(false)
        .build();
    let overlay = gtk::Overlay::builder().child(&scroller).build();
    overlay.add_overlay(&hint);
    let main = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
    main.append(&head);
    main.append(&weekdays);
    main.append(&overlay);
    let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    body.append(&main);
    body.append(side.widget());
    let failure = adw::Bin::new();
    let pages = gtk::Stack::new();
    pages.add_child(&body);
    pages.add_child(&failure);
    let root = adw::BreakpointBin::builder()
        .child(&pages)
        .width_request(200)
        .height_request(160)
        .css_classes(["view-area"])
        .vexpand(true)
        .build();
    root.set_widget_name(ViewKind::Calendar.id());

    let mode_buttons = ["Month", "Week"].map(|label| {
        gtk::ToggleButton::builder()
            .label(label)
            .css_classes(["chip"])
            .valign(gtk::Align::Center)
            .build()
    });
    mode_buttons[1].set_group(Some(&mode_buttons[0]));
    mode_buttons[0].set_active(true);
    let modes = gtk::Box::builder().css_classes(["calendar-mode"]).build();
    mode_buttons.iter().for_each(|button| modes.append(button));
    let today = chip_button("Today");
    let undated_count = gtk::Label::builder().css_classes(["value"]).build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    content.append(&gtk::Label::new(Some("No dates")));
    content.append(&undated_count);
    let undated_toggle = gtk::ToggleButton::builder()
        .child(&content)
        .css_classes(["chip", "calendar-undated-toggle"])
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    describe::set_label(&undated_toggle, "Tasks without dates");
    undated_toggle.set_widget_name("calendar-undated-toggle");
    // A click leaves the keyboard on the grid, where the next key belongs.
    let buttons = [back.upcast_ref::<gtk::Button>(), &forward, &today, undated_toggle.upcast_ref()];
    for button in buttons.into_iter().chain(mode_buttons.iter().map(Cast::upcast_ref)) {
        button.set_focus_on_click(false);
    }
    let tools = vec![undated_toggle.clone().upcast(), modes.upcast(), today.clone().upcast()];

    let now = context.data.clock().today();
    let months = MonthPicker::new(now, {
        let canvas = canvas.downgrade();
        move |day| {
            if let Some(canvas) = canvas.upgrade() {
                canvas.go_to(days.number(day));
                canvas.grab_focus();
            }
        }
    });
    title.set_popover(Some(months.popover()));

    let this = Rc::new(Calendar {
        context,
        root,
        pages,
        failure,
        body,
        title,
        months,
        canvas,
        hint,
        side,
        tools,
        mode_buttons,
        undated_toggle,
        undated_count,
        days,
        visible: Cell::new(false),
        stale: Cell::new(true),
        narrow: Cell::new(false),
        wants_side: Cell::new(None),
        mode_known: Cell::new(false),
        updating: Cell::new(false),
        shown_title: RefCell::default(),
    });
    this.connect();
    back.connect_clicked(this.call(|this| this.canvas.turn(-1)));
    forward.connect_clicked(this.call(|this| this.canvas.turn(1)));
    today.connect_clicked(this.call(|this| this.go_to_today()));
    this.arrange();
    this.load_mode();
    Rc::new(Handle(this))
}

impl Calendar {
    /// A callback for a signal that passes one value, which does not keep the view alive.
    pub fn call<T>(self: &Rc<Self>, f: impl Fn(&Rc<Self>) + 'static) -> impl Fn(&T) + 'static {
        let weak = Rc::downgrade(self);
        move |_| {
            if let Some(this) = weak.upgrade() {
                f(&this);
            }
        }
    }

    fn connect(self: &Rc<Self>) {
        let data = &self.context.data;
        let weak = Rc::downgrade(self);
        let changed = move || {
            if let Some(this) = weak.upgrade() {
                this.stale.set(true);
                this.update();
            }
        };
        let on_tasks = changed.clone();
        data.on_tasks(move |_: &TasksChange| on_tasks()).tie(&self.root);
        data.on_catalog(changed.clone()).tie(&self.root);
        // During the first sync, the hint in an empty calendar says why it is empty.
        let (empty, on_sync) = (data.clone(), changed.clone());
        data.on_sync(move || {
            if empty.tasks().tasks.is_empty() {
                on_sync();
            }
        })
        .tie(&self.root);
        self.context.options.on_change(changed).tie(&self.root);
        let title = self.call(Self::show_title);
        self.canvas.on_scroll(move || title(&())).tie(&self.root);
        let weak = Rc::downgrade(self);
        self.canvas
            .on_more(move |day| {
                if let Some(this) = weak.upgrade() {
                    this.open_day(day);
                }
            })
            .tie(&self.root);

        self.mode_buttons[1].connect_toggled(self.call(|this| {
            if !this.updating.get() {
                let week = this.mode_buttons[1].is_active();
                this.set_mode(if week { Mode::Week } else { Mode::Month });
                this.save_mode();
            }
        }));
        self.undated_toggle.connect_toggled(self.call(|this| {
            if !this.updating.get() {
                this.show_side(this.undated_toggle.is_active());
            }
        }));
        self.side.close.connect_clicked(self.call(|this| {
            this.show_side(false);
            this.canvas.grab_focus();
        }));
        self.months.popover().connect_show(self.call(|this| {
            let shown = this.days.date(this.canvas.title_day());
            this.months.show(shown, this.context.data.clock().today());
            this.months.focus();
        }));

        let narrow = max_width(&self.root, NARROW);
        for is_narrow in [true, false] {
            let arrange = self.call(move |this| {
                this.narrow.set(is_narrow);
                this.arrange();
            });
            if is_narrow {
                narrow.connect_apply(arrange);
            } else {
                narrow.connect_unapply(arrange);
            }
        }
        self.root.add_breakpoint(narrow);

        self.connect_menu();
        // First, whatever has the focus: a drag from the list has it elsewhere.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let canvas = self.canvas.downgrade();
        keys.connect_key_pressed(move |_, key, _, _| match canvas.upgrade() {
            Some(canvas) if key == gdk::Key::Escape && canvas.is_dragging() => {
                canvas.cancel_drag();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.root.add_controller(keys);

        if !data.clock().is_fixed() {
            let weak = Rc::downgrade(self);
            glib::timeout_add_seconds_local(30, move || {
                let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
                let today = this.days.number(this.context.data.clock().today());
                if today != this.canvas.plan().today {
                    // Midnight: another day is marked, and more may be overdue.
                    this.stale.set(true);
                    this.update();
                }
                glib::ControlFlow::Continue
            });
        }
    }

    fn update(self: &Rc<Self>) {
        if !self.visible.get() || !self.stale.get() {
            return;
        }
        let data = &self.context.data;
        match data.load() {
            // Local reads are fast; the empty grid is already there.
            Load::Loading => {
                let today = self.days.number(data.clock().today());
                self.show_plan(Plan::empty(self.days, today));
                self.hint.set_visible(false);
                return;
            }
            Load::Failed(error) => {
                self.failure.set_child(Some(&load_failed(data, &error)));
                self.pages.set_visible_child(&self.failure);
                return;
            }
            Load::Ready => {}
        }
        self.stale.set(false);
        self.pages.set_visible_child(&self.body);
        let started = std::time::Instant::now();
        let (now, catalog, tasks) = (data.clock().now(), data.catalog(), data.tasks());
        let settings = self.context.options.get();
        let context = query::Context {
            catalog: &catalog,
            today: now.date(),
            zone: now.time_zone(),
            first_weekday: first_weekday(),
        };
        let plan = Plan::new(&tasks.tasks, &settings, self.days, &context);
        tracing::debug!(us = started.elapsed().as_micros(), tasks = tasks.tasks.len(), "planned");
        let loading = ui_kit::why_missing(data).map(|(title, text)| format!("{title}. {text}"));
        let hint = match (plan.entries.is_empty(), plan.undated.is_empty()) {
            (false, _) => None,
            (true, _) if tasks.tasks.is_empty() => {
                Some(loading.as_deref().unwrap_or("No tasks here. Drag across days to add one."))
            }
            (true, true) if settings.filter != model::Filter::default() => {
                Some("Nothing matches the filter.")
            }
            (true, true) => Some("Everything is done. Completed and canceled tasks are hidden."),
            (true, false) => Some("No tasks with dates. Drag one from the list onto a day."),
        };
        self.hint.set_visible(hint.is_some());
        self.hint.set_text(hint.unwrap_or_default());
        self.show_plan(plan);
    }

    fn show_plan(self: &Rc<Self>, plan: Plan) {
        self.canvas.set_plan(plan);
        let plan = self.canvas.plan();
        self.side.update(&plan);
        self.undated_count.set_text(&plan.undated.len().to_string());
        self.arrange();
        self.show_title();
    }

    fn show_title(self: &Rc<Self>) {
        let day = self.canvas.title_day();
        let text = match self.canvas.mode() {
            Mode::Month => self.days.date(day).strftime("%B %Y").to_string(),
            Mode::Week => week_title(self.days, day),
        };
        if *self.shown_title.borrow() != text {
            self.title.set_label(&text);
            describe::set_label(&self.title, &text);
            self.shown_title.replace(text);
        }
    }

    /// Puts the list where there is space for it, or away.
    fn arrange(&self) {
        let any = !self.canvas.plan().undated.is_empty();
        let narrow = self.narrow.get();
        let open = any && self.wants_side.get().unwrap_or(!narrow);
        let (orientation, on, off) = if narrow {
            (gtk::Orientation::Vertical, "below", "beside")
        } else {
            (gtk::Orientation::Horizontal, "beside", "below")
        };
        self.body.set_orientation(orientation);
        let side = self.side.widget();
        side.add_css_class(on);
        side.remove_css_class(off);
        side.set_visible(open);
        self.undated_toggle.set_visible(any);
        self.updating.set(true);
        self.undated_toggle.set_active(open);
        self.updating.set(false);
    }

    pub fn show_side(&self, show: bool) {
        self.wants_side.set(Some(show));
        self.arrange();
    }

    pub fn set_mode(self: &Rc<Self>, mode: Mode) {
        self.canvas.set_mode(mode);
        self.updating.set(true);
        self.mode_buttons[usize::from(mode == Mode::Week)].set_active(true);
        self.updating.set(false);
        self.show_title();
    }

    pub fn save_mode(&self) {
        self.mode_known.set(true);
        let Ok(value) = serde_json::to_string(&self.canvas.mode()) else { return };
        let saved = self.context.data.backend().save_local(LOCAL_KEY.into(), value);
        glib::spawn_future_local(async move {
            if let Err(error) = saved.await {
                tracing::warn!(%error, "could not remember the calendar's mode");
            }
        });
    }

    fn load_mode(self: &Rc<Self>) {
        let saved = self.context.data.backend().load_local(LOCAL_KEY.into());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let saved = saved.await;
            // What was chosen meanwhile, such as with a saved view, is newer.
            let Some(this) = weak.upgrade().filter(|this| !this.mode_known.replace(true)) else {
                return;
            };
            if let Ok(Some(value)) = saved {
                this.set_mode(serde_json::from_str(&value).unwrap_or_default());
            }
        });
    }

    pub fn go_to_today(&self) {
        self.canvas.go_to(self.canvas.plan().today);
    }

    /// Opens a popover at a place inside a widget, or without one in the middle.
    pub fn pop_near(&self, popover: &gtk::Popover, at: Option<(gtk::Widget, gdk::Rectangle)>) {
        let at = at.and_then(|(widget, at)| {
            let corner = gtk::graphene::Point::new(at.x() as f32, at.y() as f32);
            let corner = widget.compute_point(&self.body, &corner)?;
            let (x, y) = (corner.x() as i32, corner.y() as i32);
            Some(gdk::Rectangle::new(x, y, at.width(), at.height()))
        });
        // On a box, because a widget that is laid out by hand cannot hold a popover.
        pop_at(popover, &self.body, at);
    }

    /// Lists every task of a day.
    fn open_day(&self, day: Day) {
        let popover = day_popover(&self.context, &self.canvas.plan(), day);
        let at = self.canvas.more_rect(day);
        self.pop_near(&popover, Some((self.canvas.clone().upcast(), at)));
        let canvas = self.canvas.downgrade();
        popover.connect_closed(move |_| {
            if let Some(canvas) = canvas.upgrade() {
                canvas.grab_focus();
            }
        });
    }
}

/// "January 17 – 23, 2027", with both months or years where they differ.
fn week_title(days: Days, day: Day) -> String {
    let first = days.date(first_day(crate::layout::week_of(day)));
    let last = days.date(first_day(crate::layout::week_of(day)) + 6);
    if first.year() != last.year() {
        let format = "%b %-d, %Y";
        format!("{} – {}", first.strftime(format), last.strftime(format))
    } else if first.month() != last.month() {
        format!("{} – {}", first.strftime("%b %-d"), last.strftime("%b %-d, %Y"))
    } else {
        format!("{} – {}", first.strftime("%B %-d"), last.strftime("%-d, %Y"))
    }
}

/// Some methods need a counted reference to the view.
#[derive(Debug)]
struct Handle(Rc<Calendar>);

impl View for Handle {
    fn kind(&self) -> ViewKind {
        ViewKind::Calendar
    }

    fn widget(&self) -> gtk::Widget {
        self.0.root.clone().upcast()
    }

    fn set_scope(&self, _: Scope) {
        self.0.stale.set(true);
        self.0.canvas.cancel_drag();
        self.0.wants_side.set(None);
        self.0.go_to_today();
        self.0.update();
    }

    fn set_visible(&self, visible: bool) {
        self.0.visible.set(visible);
        self.0.canvas.cancel_drag();
        self.0.update();
    }

    fn focus(&self) {
        let cursor = self.0.context.selection.cursor();
        let undated = cursor.is_some_and(|task| self.0.canvas.plan().undated(task).is_some());
        if undated && self.0.side.widget().is_visible() {
            self.0.side.focus();
        } else {
            self.0.canvas.grab_focus();
        }
    }

    fn toolbar(&self) -> Vec<gtk::Widget> {
        self.0.tools.clone()
    }

    fn commands(&self) -> Vec<Command> {
        commands::all(&self.0)
    }

    fn anchor(&self, task: TaskId, _: Property) -> Option<(gtk::Widget, gdk::Rectangle)> {
        self.0.place_of(task)
    }

    fn arrangement(&self) -> Option<serde_json::Value> {
        let (mode, undated) = (self.0.canvas.mode(), self.0.wants_side.get());
        let known = self.0.mode_known.get();
        known.then(|| serde_json::to_value(Arrangement { mode, undated }).ok())?
    }

    fn arrange(&self, arrangement: &serde_json::Value) {
        match Arrangement::deserialize(arrangement) {
            Ok(Arrangement { mode, undated }) => {
                self.0.set_mode(mode);
                self.0.save_mode();
                self.0.wants_side.set(undated);
                self.0.arrange();
            }
            Err(error) => tracing::warn!(%error, "a saved view has an unreadable calendar"),
        }
    }

    /// The week at the top, and whether weeks are shown. Zero stands for "nowhere yet".
    fn position(&self) -> Position {
        let week = self.0.canvas.mode() == Mode::Week;
        Position { x: f64::from(u8::from(week)), y: self.0.canvas.top() }
    }

    fn restore(&self, position: Position) {
        self.0.mode_known.set(true);
        self.0.set_mode(if position.x > 0.0 { Mode::Week } else { Mode::Month });
        self.0.canvas.scroll_to(position.y, false);
        self.0.show_title();
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::{Weekday, date};

    use super::*;

    #[test]
    fn week_titles_name_each_month_and_year_once() {
        let days = Days::starting_on(Weekday::Sunday);
        let title = |day| week_title(days, days.number(day));
        assert_eq!(title(date(2027, 1, 18)), "January 17 – 23, 2027");
        assert_eq!(title(date(2027, 2, 1)), "Jan 31 – Feb 6, 2027");
        assert_eq!(title(date(2027, 1, 1)), "Dec 27, 2026 – Jan 2, 2027");
    }
}
