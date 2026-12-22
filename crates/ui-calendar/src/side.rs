//! The list of tasks without dates, beside or below the grid.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use model::{Color, TaskId};
use ui_kit::{Swatch, ViewContext, describe, format, icon_button};

use crate::canvas::Canvas;
use crate::plan::Plan;

/// What a row shows.
#[derive(Clone, Debug, PartialEq)]
struct Undated {
    task: TaskId,
    title: String,
    status: String,
    color: Color,
}

#[derive(Debug)]
struct RowWidgets {
    root: gtk::Box,
    swatch: Swatch,
    title: gtk::Label,
    task: Cell<Option<TaskId>>,
}

type Rows = Rc<RefCell<Vec<RowWidgets>>>;

#[derive(Debug)]
pub struct Side {
    root: gtk::Box,
    count: gtk::Label,
    pub close: gtk::Button,
    list: gtk::ListView,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    rows: Rows,
    shown: RefCell<Vec<Undated>>,
    context: ViewContext,
}

impl Side {
    pub fn new(context: &ViewContext, canvas: &Canvas) -> Rc<Self> {
        let title = gtk::Label::builder().label("No dates").css_classes(["heading"]).build();
        let count = gtk::Label::builder().css_classes(["dimmed"]).xalign(0.0).hexpand(true).build();
        let close = icon_button("window-close-symbolic", "Hide tasks without dates");
        let head = gtk::Box::builder().spacing(6).css_classes(["head"]).build();
        head.append(&title);
        head.append(&count);
        head.append(&close);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::builder()
            .model(&store)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let rows = Rows::default();
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&factory(&rows))
            .css_classes(["navigation-sidebar"])
            .build();
        describe::set_label(&list, "Tasks without dates");
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .build();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["calendar-side"])
            // The grid gets all the space there is; the titles inside must not claim any of it.
            .hexpand(false)
            .vexpand(false)
            .build();
        root.set_widget_name("calendar-undated");
        root.append(&head);
        root.append(&scroller);

        let this = Rc::new(Self {
            root,
            count,
            close,
            list,
            store,
            selection,
            rows,
            shown: RefCell::default(),
            context: context.clone(),
        });
        this.connect(canvas);
        this
    }

    fn connect(self: &Rc<Self>, canvas: &Canvas) {
        let weak = Rc::downgrade(self);
        self.list.connect_activate({
            let weak = weak.clone();
            move |_, at| {
                if let Some(this) = weak.upgrade()
                    && let Some(task) = this.task_at(at)
                {
                    this.context.navigate.open_task(task);
                }
            }
        });
        self.selection.connect_selected_notify({
            let weak = weak.clone();
            move |selection| {
                if let Some(this) = weak.upgrade()
                    && let Some(task) = this.task_at(selection.selected())
                {
                    this.context.selection.select_only(task);
                }
            }
        });
        self.context
            .selection
            .on_change({
                let weak = weak.clone();
                move || {
                    if let Some(this) = weak.upgrade() {
                        this.follow_selection();
                    }
                }
            })
            .tie(&self.root);

        // Before the list sees the press, because rows take it for themselves.
        let drag = gtk::GestureDrag::new();
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        let held: Rc<Cell<Option<TaskId>>> = Rc::default();
        drag.connect_drag_begin({
            let (weak, held) = (weak.clone(), held.clone());
            move |_, x, y| held.set(weak.upgrade().and_then(|this| this.pick(x, y)))
        });
        drag.connect_drag_update({
            let (weak, held, canvas) = (weak, held.clone(), canvas.downgrade());
            move |gesture, dx, dy| {
                let (Some(this), Some(canvas)) = (weak.upgrade(), canvas.upgrade()) else { return };
                let (Some(task), Some((x, y))) = (held.get(), gesture.start_point()) else {
                    return;
                };
                if !canvas.is_dragging() {
                    if !this.list.drag_check_threshold(0, 0, dx as i32, dy as i32) {
                        return;
                    }
                    if gesture.set_state(gtk::EventSequenceState::Claimed) {
                        this.list.set_cursor_from_name(Some("grabbing"));
                        canvas.lift_undated(task);
                    }
                }
                let at = gtk::graphene::Point::new((x + dx) as f32, (y + dy) as f32);
                let at = this.list.compute_point(&canvas, &at);
                let at = at.map(|at| (f64::from(at.x()), f64::from(at.y())));
                let (width, height) = (f64::from(canvas.width()), f64::from(canvas.height()));
                let inside =
                    at.filter(|(x, y)| (0.0..width).contains(x) && (0.0..height).contains(y));
                canvas.drag_to(inside);
            }
        });
        let end = {
            let (list, canvas) = (self.list.downgrade(), canvas.downgrade());
            move |drops: bool| {
                held.set(None);
                if let (Some(list), Some(canvas)) = (list.upgrade(), canvas.upgrade()) {
                    list.set_cursor_from_name(None);
                    if !canvas.is_dragging() {
                    } else if drops {
                        canvas.drop_here();
                    } else {
                        canvas.cancel_drag();
                    }
                }
            }
        };
        drag.connect_drag_end({
            let end = end.clone();
            move |_, _, _| end(true)
        });
        drag.connect_cancel(move |_, _| end(false));
        self.list.add_controller(drag);
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn focus(&self) {
        self.list.grab_focus();
    }

    /// Shows the tasks of a plan. Leaves the list alone if nothing in it changed.
    pub fn update(&self, plan: &Plan) {
        let rows: Vec<Undated> = plan
            .undated
            .iter()
            .map(|entry| Undated {
                task: entry.task,
                title: entry.title.clone(),
                status: entry.status.clone(),
                color: entry.color,
            })
            .collect();
        if *self.shown.borrow() == rows {
            return;
        }
        self.count.set_text(&rows.len().to_string());
        // Only what is different, so that the list keeps its place.
        let (from, removed, added) = {
            let shown = self.shown.borrow();
            let same = shown.iter().zip(&rows).take_while(|(old, new)| old == new).count();
            let ends = shown[same..].iter().rev().zip(rows[same..].iter().rev());
            let after = ends.take_while(|(old, new)| old == new).count();
            (same, shown.len() - same - after, rows[same..rows.len() - after].to_vec())
        };
        self.shown.replace(rows);
        let added: Vec<_> = added.into_iter().map(glib::BoxedAnyObject::new).collect();
        let position = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        self.store.splice(position(from), position(removed), &added);
        self.follow_selection();
    }

    fn task_at(&self, at: u32) -> Option<TaskId> {
        self.shown.borrow().get(at as usize).map(|row| row.task)
    }

    fn follow_selection(&self) {
        let cursor = self.context.selection.cursor();
        let at = self.shown.borrow().iter().position(|row| Some(row.task) == cursor);
        let at = at.and_then(|at| u32::try_from(at).ok()).unwrap_or(gtk::INVALID_LIST_POSITION);
        if self.selection.selected() != at {
            self.selection.set_selected(at);
        }
    }

    pub fn list(&self) -> &gtk::ListView {
        &self.list
    }

    pub fn has_focus(&self) -> bool {
        self.list.focus_child().is_some_and(|row| row.has_focus())
    }

    /// The task of the row at a point of the list.
    pub fn pick(&self, x: f64, y: f64) -> Option<TaskId> {
        let mut at = self.list.pick(x, y, gtk::PickFlags::DEFAULT);
        let rows = self.rows.borrow();
        while let Some(widget) = at {
            let row = rows.iter().find(|row| {
                *row.root.upcast_ref::<gtk::Widget>() == widget
                    || row.root.is_ancestor(&widget) && widget.css_name() == "row"
            });
            if let Some(row) = row {
                return row.task.get();
            }
            at = widget.parent();
        }
        None
    }

    /// Where the row of a task is, for a picker.
    pub fn anchor(&self, task: TaskId) -> Option<(gtk::Widget, gdk::Rectangle)> {
        let rows = self.rows.borrow();
        let row = rows.iter().find(|row| row.task.get() == Some(task) && row.root.is_mapped())?;
        let (width, height) = (row.root.width(), row.root.height());
        Some((row.root.clone().upcast(), gdk::Rectangle::new(0, 0, width, height)))
    }
}

fn factory(rows: &Rows) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup({
        let rows = rows.clone();
        move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
            let swatch = Swatch::new(Color::NEUTRAL);
            let title = gtk::Label::builder()
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            let root = gtk::Box::builder().spacing(8).css_classes(["undated"]).build();
            root.append(&swatch);
            root.append(&title);
            item.set_child(Some(&root));
            rows.borrow_mut().push(RowWidgets { root, swatch, title, task: Cell::new(None) });
        }
    });
    factory.connect_teardown({
        let rows = rows.clone();
        move |_, item| {
            let child = item.downcast_ref::<gtk::ListItem>().and_then(ListItemExt::child);
            rows.borrow_mut().retain(|row| Some(row.root.upcast_ref()) != child.as_ref());
        }
    });
    let bind = |rows: &Rows, item: &glib::Object, bound: bool| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let Some(data) = item.item().and_downcast::<glib::BoxedAnyObject>() else { return };
        let (data, child) = (data.borrow::<Undated>(), item.child());
        let rows = rows.borrow();
        let row = rows.iter().find(|row| Some(row.root.upcast_ref()) == child.as_ref());
        let Some(row) = row else { return };
        row.task.set(bound.then_some(data.task));
        if bound {
            row.swatch.set_color(data.color);
            row.title.set_text(&data.title);
            item.set_accessible_label(&data.title);
            item.set_accessible_description(&data.status);
        }
    };
    factory.connect_bind({
        let rows = rows.clone();
        move |_, item| bind(&rows, item, true)
    });
    factory.connect_unbind({
        let rows = rows.clone();
        move |_, item| bind(&rows, item, false)
    });
    factory
}

/// The tasks of one day, for a day with more of them than fit.
pub fn day_popover(context: &ViewContext, plan: &Plan, day: crate::layout::Day) -> gtk::Popover {
    let title = gtk::Label::builder()
        .label(format::long_date(plan.days.date(day)))
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["calendar-day-list"])
        .build();
    let catalog = context.data.catalog();
    let today = plan.days.date(plan.today);
    let mut tasks = Vec::new();
    for entry in plan.on(day).into_iter().map(|at| &plan.entries[at]) {
        let row = gtk::Box::builder().spacing(8).build();
        row.append(&Swatch::new(entry.color));
        let name = gtk::Label::builder()
            .label(&entry.title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(34)
            .build();
        row.append(&name);
        if entry.is_overdue {
            let mark = gtk::Label::builder().label("overdue").css_classes(["error", "caption"]);
            row.append(&mark.build());
        }
        let due = entry.schedule.due().map(|due| format::short_date(due, today));
        let due = match due {
            Some(due) if entry.schedule.is_milestone() => format!("◆ {due}"),
            Some(due) => format!("→ {due}"),
            None => String::new(),
        };
        row.append(&gtk::Label::builder().label(due).css_classes(["dimmed", "caption"]).build());
        let people = entry.people.iter().filter_map(|id| catalog.contacts.get(id)).cloned();
        let avatars = ui_kit::Avatars::new();
        avatars.set_people(people.collect());
        row.append(&avatars);
        let row = gtk::ListBoxRow::builder().child(&row).build();
        describe::set_label(&row, &format!("{}, {}", entry.title, crate::draw::facts(entry, plan)));
        list.append(&row);
        tasks.push(entry.task);
    }
    let scroller = gtk::ScrolledWindow::builder()
        .child(&list)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(360)
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["calendar-day"])
        .build();
    content.append(&title);
    content.append(&scroller);
    let popover =
        gtk::Popover::builder().child(&content).has_arrow(false).css_classes(["picker"]).build();
    popover.set_widget_name("calendar-day");
    let context = context.clone();
    let weak = popover.downgrade();
    list.connect_row_activated(move |_, row| {
        let task = usize::try_from(row.index()).ok().and_then(|at| tasks.get(at));
        if let Some(popover) = weak.upgrade() {
            popover.popdown();
        }
        if let Some(task) = task {
            context.selection.select_only(*task);
            context.navigate.open_task(*task);
        }
    });
    popover.connect_show(move |_| {
        if let Some(first) = list.row_at_index(0) {
            first.grab_focus();
        }
    });
    popover
}
