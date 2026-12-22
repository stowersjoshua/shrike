//! The view: follows the data, scrolls and zooms.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Property, Scope, TaskId};
use serde::Deserialize;
use timeline::{Plan, Point, Scale, Zoom};
use ui_kit::{
    Command, Palette, Position, SIDEWAYS_BAR, TasksChange, View, ViewContext, ViewKind,
    chip_button, chip_menu, chip_toggle, describe, slim_sideways_bar,
};

use crate::canvas::{Canvas, Layer};
use crate::chart::{Chart, Column};
use crate::choice::Arrangement;
use crate::draw::{self, Ink, Marks, Pen};
use crate::edit::Nudge;
use crate::pointer::Press;

/// What has to happen before the view is shown again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stale {
    #[default]
    No,
    /// The filter, the names or today changed.
    Rows,
    Plan,
}

pub struct Gantt {
    pub this: Weak<Self>,
    pub context: ViewContext,
    pub chart: RefCell<Chart>,
    pub marks: RefCell<Marks>,
    pub ink: Ink,
    pub root: gtk::Stack,
    pub message: adw::Bin,
    pub canvas: Canvas,
    pub scroller: gtk::ScrolledWindow,
    pub critical: gtk::ToggleButton,
    pub zoom: gtk::MenuButton,
    pub today: gtk::Button,
    pub zoom_action: gio::SimpleAction,
    /// For the menus of the filter bar.
    pub actions: gio::SimpleActionGroup,
    pub settings: gtk::Popover,
    /// Which font the sizes were chosen for.
    pub font: Cell<u32>,
    pub commands: OnceCell<Vec<Command>>,

    pub scope: Cell<Option<Scope>>,
    pub visible: Cell<bool>,
    pub stale: Cell<Stale>,
    /// The timeline has been placed for this scope.
    pub opened: Cell<bool>,
    pub restore: Cell<Option<Position>>,
    pub reveal: Cell<Option<TaskId>>,
    /// The selection is being changed from here.
    pub choosing: Cell<bool>,
    /// The scroll range is being changed from here.
    pub adjusting: Cell<bool>,
    pub animation: RefCell<Option<adw::TimedAnimation>>,
    /// Where the animation ends, so that the next step starts there.
    pub goal: Cell<Option<Scale>>,
    pub save_timer: RefCell<Option<glib::SourceId>>,
    /// The saved layout was read, or something newer came first.
    pub layout_known: Cell<bool>,

    pub press: Cell<Press>,
    /// Where and when a pointer to a bar was clicked last.
    pub followed: Cell<Option<(Point, Instant)>>,
    pub ticking: Cell<bool>,
    pub cursor_name: Cell<&'static str>,
    /// A key was used last, not the pointer, so the cursor needs an outline.
    pub by_key: Cell<bool>,
    pub nudge: RefCell<Option<Nudge>>,
    /// Counts the previews that were held, so that a late answer does not remove a newer one.
    pub held: Cell<u64>,
    pub note_timer: RefCell<Option<glib::SourceId>>,
    /// How often each layer was drawn.
    #[cfg(test)]
    pub drawn: Cell<[u32; Layer::ALL.len()]>,
}

impl Gantt {
    pub fn new(context: ViewContext) -> Rc<Self> {
        let this = Rc::new_cyclic(|weak: &Weak<Self>| {
            let drawn = weak.clone();
            let canvas = Canvas::new(move |layer, snapshot| {
                if let Some(this) = drawn.upgrade() {
                    this.draw(layer, snapshot);
                }
            });
            canvas.set_widget_name("gantt");
            describe::set_label(&canvas, "Gantt chart");
            let scroller = gtk::ScrolledWindow::builder()
                .child(&canvas)
                .hexpand(true)
                .vexpand(true)
                .css_classes(["view-area"])
                .build();
            // The canvas ends above the sideways scroll bar, or that would lie over the lowest row.
            slim_sideways_bar(&scroller);
            canvas.set_margin_bottom(SIDEWAYS_BAR);
            let message = adw::Bin::builder().css_classes(["view-area"]).build();
            let root = gtk::Stack::builder().build();
            root.add_named(&scroller, Some("chart"));
            root.add_named(&message, Some("message"));

            let plan = Plan::new(model::TaskSet::default(), context.data.catalog());
            let zoom_action = gio::SimpleAction::new_stateful(
                "zoom",
                Some(glib::VariantTy::STRING),
                &Zoom::Weeks.name().to_variant(),
            );
            Self {
                this: weak.clone(),
                chart: RefCell::new(Chart::new(plan, context.data.clock().today())),
                marks: RefCell::default(),
                ink: Ink::default(),
                root,
                message,
                canvas,
                scroller,
                critical: chip_toggle("Critical path", false),
                zoom: chip_menu(Zoom::Weeks.name(), &zoom_menu()),
                today: chip_button("Today"),
                zoom_action,
                actions: gio::SimpleActionGroup::new(),
                settings: settings_menu().upcast(),
                font: Cell::new(0),
                commands: OnceCell::new(),
                scope: Cell::new(context.data.scope()),
                visible: Cell::new(false),
                stale: Cell::new(Stale::Plan),
                opened: Cell::new(false),
                restore: Cell::new(None),
                reveal: Cell::new(None),
                choosing: Cell::new(false),
                adjusting: Cell::new(false),
                animation: RefCell::default(),
                goal: Cell::new(None),
                save_timer: RefCell::default(),
                layout_known: Cell::new(false),
                press: Cell::default(),
                followed: Cell::new(None),
                ticking: Cell::new(false),
                cursor_name: Cell::new("default"),
                by_key: Cell::new(false),
                nudge: RefCell::default(),
                held: Cell::new(0),
                note_timer: RefCell::default(),
                #[cfg(test)]
                drawn: Cell::default(),
                context,
            }
        });
        let _new = this.commands.set(this.build_commands());
        this.connect();
        this.load_layout();
        this
    }

    /// Makes a callback that does nothing once the view is gone.
    pub fn call(&self, f: impl Fn(&Self) + 'static) -> impl Fn() + 'static {
        let weak = self.this.clone();
        move || {
            if let Some(this) = weak.upgrade() {
                f(&this);
            }
        }
    }

    fn connect(&self) {
        let (data, canvas) = (&self.context.data, &self.canvas);
        canvas.on_scroll(self.call(Self::scrolled));
        canvas.on_ask(self.call(Self::speak_rows));
        let weak = self.this.clone();
        canvas.on_resize(move |width, height| {
            if let Some(this) = weak.upgrade() {
                this.resized(width, height);
            }
        });
        canvas.connect_scale_factor_notify({
            let changed = self.call(Self::style_changed);
            move |_| changed()
        });
        self.canvas.connect_has_focus_notify({
            let changed = self.call(|this| {
                // The popover that asks for a number takes the focus too, and keeps the change open.
                if !this.canvas.has_focus() && this.nudge_waits() {
                    this.finish_nudge();
                }
                this.canvas.redraw(&[Layer::Front]);
                this.speak_cursor();
            });
            move |_| changed()
        });

        let weak = self.this.clone();
        data.on_tasks(move |change| {
            let Some(this) = weak.upgrade() else { return };
            match change {
                TasksChange::Reset => this.outdated(Stale::Plan),
                TasksChange::Patched(ids)
                    if this.visible.get() && this.stale.get() < Stale::Plan =>
                {
                    this.patch(ids);
                }
                TasksChange::Patched(_) => this.outdated(Stale::Plan),
            }
        })
        .tie(canvas);
        data.on_catalog(self.call(|this| {
            this.ink.clear();
            this.chart.borrow_mut().plan.set_catalog(this.context.data.catalog());
            this.outdated(Stale::Rows);
        }))
        .tie(canvas);
        self.context.options.on_change(self.call(|this| this.outdated(Stale::Rows))).tie(canvas);
        self.context.selection.on_change(self.call(Self::selection_changed)).tie(canvas);
        self.context.prefs.on_change(self.call(Self::style_changed)).tie(canvas);
        Palette::on_change(self.call(Self::style_changed)).tie(canvas);
        if !data.clock().is_fixed() {
            let weak = self.this.clone();
            glib::timeout_add_seconds_local(30, move || {
                let Some(this) = weak.upgrade() else { return glib::ControlFlow::Break };
                let today = this.context.data.clock().today();
                if this.chart.borrow().today != today {
                    this.chart.borrow_mut().today = today;
                    this.outdated(Stale::Rows);
                }
                glib::ControlFlow::Continue
            });
        }

        self.critical.connect_toggled({
            let weak = self.this.clone();
            move |button| {
                if let Some(this) = weak.upgrade() {
                    this.set_critical(button.is_active());
                }
            }
        });
        self.critical.set_widget_name("gantt-critical");
        self.zoom.set_widget_name("gantt-zoom");
        self.today.connect_clicked({
            let run = self.call(Self::go_to_today);
            move |_| run()
        });
        self.today.set_widget_name("gantt-today");
        // A click leaves the keyboard on the chart, where the next key belongs.
        self.critical.set_focus_on_click(false);
        self.today.set_focus_on_click(false);
        self.connect_menus();
        self.connect_pointer();
        self.connect_keys();
        let weak = self.this.clone();
        describe::set_parts(canvas, move || {
            weak.upgrade().map(|this| this.parts()).unwrap_or_default()
        });
    }

    fn connect_menus(&self) {
        let actions = &self.actions;
        let weak = self.this.clone();
        self.zoom_action.connect_activate(move |_, name| {
            let name = name.and_then(|name| name.str().map(str::to_owned));
            let zoom = Zoom::ALL.into_iter().find(|z| Some(z.name()) == name.as_deref());
            if let (Some(this), Some(zoom)) = (weak.upgrade(), zoom) {
                this.zoom_to(zoom.pixels_per_day());
            }
        });
        actions.add_action(&self.zoom_action);
        let simple = |name: &str, run: fn(&Self)| {
            let action = gio::SimpleAction::new(name, None);
            let run = self.call(run);
            action.connect_activate(move |_, _| run());
            actions.add_action(&action);
        };
        simple("fit", Self::fit);
        simple("expand-all", |this| this.fold_all(false));
        simple("collapse-all", |this| this.fold_all(true));
        for (at, column) in Column::ALL.into_iter().enumerate() {
            let name = column_action(column);
            let action = gio::SimpleAction::new_stateful(&name, None, &true.to_variant());
            let weak = self.this.clone();
            action.connect_activate(move |action, _| {
                let Some(this) = weak.upgrade() else { return };
                let on = !action.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
                action.set_state(&on.to_variant());
                this.change_layout(|layout| layout.columns[at] = on);
            });
            actions.add_action(&action);
        }
        self.zoom.insert_action_group("gantt", Some(actions));
        self.settings.insert_action_group("gantt", Some(actions));
    }

    // ---- Drawing ----

    /// The font can change at any time, and GTK does not tell. Its text context counts changes.
    pub fn font_changed(&self) -> bool {
        let now = self.canvas.pango_context().serial();
        self.font.replace(now) != now
    }

    pub fn draw(&self, layer: Layer, snapshot: &gtk::Snapshot) {
        if layer == Layer::Base && self.font_changed() {
            glib::idle_add_local_once(self.call(Self::style_changed));
        }
        // A frame can be asked for while something else is being changed; then another follows.
        let (Ok(chart), Ok(marks)) = (self.chart.try_borrow(), self.marks.try_borrow()) else {
            return;
        };
        #[cfg(test)]
        {
            let mut drawn = self.drawn.get();
            drawn[layer as usize] += 1;
            self.drawn.set(drawn);
        }
        draw::layer(layer, &self.pen(snapshot, chart.density), &chart, &marks);
    }

    pub fn pen<'a>(&'a self, snapshot: &'a gtk::Snapshot, density: f64) -> Pen<'a> {
        Pen {
            snapshot,
            ink: &self.ink,
            palette: Palette::current(),
            widget: self.canvas.upcast_ref(),
            density,
            focus: self.canvas.has_visible_focus()
                || (self.by_key.get() && self.canvas.has_focus()),
        }
    }

    pub fn redraw(&self) {
        self.canvas.outdated_rows();
        self.canvas.redraw(&Layer::ALL);
    }

    pub fn style_changed(&self) {
        self.ink.clear();
        let context = self.canvas.pango_context();
        let metrics = context.metrics(None, None);
        let scale = f64::from(gtk::pango::SCALE);
        let line = f64::from(metrics.ascent() + metrics.descent()) / scale;
        let letter = f64::from(metrics.approximate_digit_width()) / scale;
        let density = self.context.prefs.get().density;
        {
            let mut chart = self.chart.borrow_mut();
            let native = self.canvas.native().and_then(|n| n.surface());
            chart.density = native.map_or(1.0, |surface| surface.scale());
            let rows = chart.scroll / chart.metrics.row_height;
            chart.set_font(density, line, letter);
            // The same row stays on top.
            let scroll = rows * chart.metrics.row_height;
            chart.set_scroll(scroll);
            chart.clamp_scroll();
        }
        self.place(None);
    }

    fn resized(&self, width: i32, height: i32) {
        if self.font_changed() {
            self.style_changed();
        }
        let cursor_in_view = {
            let chart = self.chart.borrow();
            if (chart.frame.width, chart.frame.height) == (width.into(), height.into()) {
                return;
            }
            self.context.selection.cursor().filter(|task| chart.bar_of(*task).is_some())
        };
        {
            let mut chart = self.chart.borrow_mut();
            chart.set_size(width.into(), height.into());
            chart.clamp_scroll();
        }
        if self.opened.get() {
            // The detail pane may have opened over the bar that it is about.
            if let Some(task) = cursor_in_view {
                self.show_task(task);
            }
            self.place(None);
        } else {
            self.settle();
        }
    }

    /// Tells a screen reader.
    pub fn say(&self, text: &str) {
        ui_kit::announce(&self.canvas, text);
    }
}

impl View for Gantt {
    fn kind(&self) -> ViewKind {
        ViewKind::Gantt
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    fn set_scope(&self, scope: Scope) {
        if self.scope.replace(Some(scope)) == Some(scope) {
            return;
        }
        self.finish_nudge();
        self.stop_animation();
        self.opened.set(false);
        self.restore.set(None);
        self.reveal.set(None);
        self.marks.replace(Marks::default());
        self.chart.borrow_mut().rows = timeline::Rows::new();
        self.outdated(Stale::Plan);
    }

    fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
        if visible {
            self.update();
            if self.opened.get() {
                self.settle();
            }
        } else {
            self.finish_nudge();
            self.stop_animation();
        }
    }

    fn focus(&self) {
        if self.root.visible_child_name().as_deref() == Some("message") {
            self.message.child_focus(gtk::DirectionType::TabForward);
        } else {
            self.canvas.grab_focus();
        }
    }

    fn toolbar(&self) -> Vec<gtk::Widget> {
        vec![
            self.critical.clone().upcast(),
            self.zoom.clone().upcast(),
            self.today.clone().upcast(),
        ]
    }

    fn settings_popover(&self) -> Option<gtk::Popover> {
        Some(self.settings.clone())
    }

    fn commands(&self) -> Vec<Command> {
        self.commands.get().cloned().unwrap_or_default()
    }

    fn anchor(&self, task: TaskId, property: Property) -> Option<(gtk::Widget, gdk::Rectangle)> {
        Some((self.canvas.clone().upcast(), self.place_of_value(task, property)?))
    }

    fn arrangement(&self) -> Option<serde_json::Value> {
        self.layout_known.get().then(|| serde_json::to_value(self.arranged()).ok())?
    }

    fn arrange(&self, arrangement: &serde_json::Value) {
        match Arrangement::deserialize(arrangement) {
            Ok(arrangement) => self.arrange_as(arrangement),
            Err(error) => tracing::warn!(%error, "a saved view has an unreadable Gantt chart"),
        }
    }

    fn position(&self) -> Position {
        let chart = self.chart.borrow();
        Position { x: chart.scale.day_at(0.0), y: chart.scroll }
    }

    fn restore(&self, position: Position) {
        if self.opened.get() && self.stale.get() == Stale::No {
            self.reveal.set(None);
            self.go_to(position);
            self.place(None);
        } else {
            self.restore.set(Some(position));
        }
    }
}

impl std::fmt::Debug for Gantt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gantt").field("scope", &self.scope).finish_non_exhaustive()
    }
}

fn zoom_menu() -> gtk::PopoverMenu {
    let menu = gio::Menu::new();
    let steps = gio::Menu::new();
    for zoom in Zoom::ALL {
        steps.append(Some(zoom.name()), Some(&format!("gantt.zoom::{}", zoom.name())));
    }
    menu.append_section(None, &steps);
    let more = gio::Menu::new();
    more.append(Some("Fit the whole plan"), Some("gantt.fit"));
    menu.append_section(None, &more);
    gtk::PopoverMenu::from_model(Some(&menu))
}

pub fn column_action(column: Column) -> String {
    format!("column-{}", column.title().to_lowercase())
}

fn settings_menu() -> gtk::PopoverMenu {
    let menu = gio::Menu::new();
    let columns = gio::Menu::new();
    for column in Column::ALL {
        columns.append(Some(column.title()), Some(&format!("gantt.{}", column_action(column))));
    }
    menu.append_section(Some("Columns"), &columns);
    let rows = gio::Menu::new();
    rows.append(Some("Expand all"), Some("gantt.expand-all"));
    rows.append(Some("Collapse all"), Some("gantt.collapse-all"));
    menu.append_section(None, &rows);
    gtk::PopoverMenu::from_model(Some(&menu))
}
