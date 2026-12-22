//! Stand-ins for the views until their crates are ready.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{Scope, TaskId, query};
use ui_kit::{
    Avatars, Command, CommandGroup, Load, Swatch, View, ViewContext, ViewKind, chip_button,
    empty_state, format,
};

/// Shows the number of tasks per status and a plain list, to have something to click.
#[derive(Debug)]
struct Placeholder {
    kind: ViewKind,
    context: ViewContext,
    root: gtk::ScrolledWindow,
    content: gtk::Box,
    visible: Cell<bool>,
    stale: Cell<bool>,
    rows: RefCell<Vec<(TaskId, gtk::Button)>>,
}

pub fn view(kind: ViewKind, context: ViewContext) -> Rc<dyn View> {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["placeholder"])
        .build();
    let clamp = adw::Clamp::builder().child(&content).maximum_size(860).build();
    let root = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .css_classes(["view-area"])
        .vexpand(true)
        .build();
    root.set_widget_name(kind.id());
    let this = Rc::new(Placeholder {
        kind,
        context,
        root,
        content,
        visible: Cell::new(false),
        stale: Cell::new(true),
        rows: RefCell::default(),
    });
    let changed = {
        let this = Rc::downgrade(&this);
        move || {
            if let Some(this) = this.upgrade() {
                this.stale.set(true);
                this.update();
            }
        }
    };
    this.context
        .data
        .on_tasks({
            let changed = changed.clone();
            move |_| changed()
        })
        .tie(&this.root);
    this.context.data.on_catalog(changed.clone()).tie(&this.root);
    this.context.options.on_change(changed).tie(&this.root);
    let weak = Rc::downgrade(&this);
    this.context
        .selection
        .on_change(move || {
            if let Some(this) = weak.upgrade() {
                this.show_selection();
            }
        })
        .tie(&this.root);
    this
}

impl Placeholder {
    fn update(&self) {
        if !self.visible.get() || !self.stale.replace(false) {
            return;
        }
        let focus = self.root.root().and_then(|root| root.focus());
        let focused = focus.is_some_and(|focus| focus.is_ancestor(&self.content));
        while let Some(old) = self.content.first_child() {
            self.content.remove(&old);
        }
        self.rows.borrow_mut().clear();
        let data = &self.context.data;
        match data.load() {
            // Local reads are fast; a spinner would only flash.
            Load::Loading => return,
            Load::Failed(error) => {
                let page = empty_state("dialog-error-symbolic", "Could not load tasks", &error);
                self.content.append(&page);
                return;
            }
            Load::Ready => {}
        }
        let catalog = data.catalog();
        let today = data.clock().today();
        let tasks = data.tasks();
        if tasks.tasks.is_empty() {
            let page = empty_state(self.kind.icon(), "No tasks here", "Press Ctrl+N to add one.");
            self.content.append(&page);
            return;
        }
        let (now, settings) = (data.clock().now(), self.context.options.get());
        let context = query::Context { catalog: &catalog, today, zone: now.time_zone() };
        let shown = query::table(&tasks.tasks, &settings, &context);
        let hidden = tasks.tasks.len() - shown.matches;
        let mut text = format!("{} · {}", self.kind.title(), format::count(shown.matches, "task"));
        if hidden > 0 {
            text.push_str(&format!(", {hidden} hidden by the filter"));
        }
        let title = gtk::Label::builder().label(text).xalign(0.0).css_classes(["title-4"]).build();
        self.content.append(&title);

        let mut counts = BTreeMap::new();
        for task in &tasks.tasks {
            *counts.entry(task.status).or_insert(0_usize) += 1;
        }
        let summary = adw::WrapBox::builder().child_spacing(16).line_spacing(6).build();
        summary.add_css_class("summary");
        for (id, count) in counts {
            let Some(status) = catalog.statuses.get(&id) else { continue };
            let item = gtk::Box::new(gtk::Orientation::Horizontal, 7);
            item.append(&Swatch::new(status.color));
            item.append(&gtk::Label::new(Some(&format!("{} {count}", status.name))));
            summary.append(&item);
        }
        self.content.append(&summary);

        for row in shown.rows.iter().take(200) {
            let (task, indent) = (&tasks.tasks[row.task], 18 * row.depth.min(5) as i32);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.set_margin_start(indent);
            if let Some(status) = catalog.statuses.get(&task.status) {
                row.append(&Swatch::new(status.color));
            }
            let title = gtk::Label::builder()
                .label(&task.title)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build();
            row.append(&title);
            let people = Avatars::new();
            people.set_people(
                task.assignees.iter().filter_map(|id| catalog.contacts.get(id)).cloned().collect(),
            );
            row.append(&people);
            let due = task.schedule.due().map(|due| format::short_date(due, today));
            let due = gtk::Label::builder()
                .label(due.unwrap_or_default())
                .width_chars(7)
                .xalign(1.0)
                .css_classes(["dimmed"])
                .build();
            row.append(&due);
            let button =
                gtk::Button::builder().child(&row).css_classes(["flat", "task-row"]).build();
            let (selection, navigate, id) =
                (self.context.selection.clone(), self.context.navigate.clone(), task.id);
            button.connect_clicked(move |_| {
                selection.select_only(id);
                navigate.open_task(id);
            });
            self.content.append(&button);
            self.rows.borrow_mut().push((task.id, button));
        }
        self.show_selection();
        if focused {
            self.focus();
        }
    }

    fn show_selection(&self) {
        for (id, row) in self.rows.borrow().iter() {
            if self.context.selection.contains(*id) {
                row.set_state_flags(gtk::StateFlags::SELECTED, false);
            } else {
                row.unset_state_flags(gtk::StateFlags::SELECTED);
            }
        }
    }
}

impl View for Placeholder {
    fn kind(&self) -> ViewKind {
        self.kind
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    fn set_scope(&self, _: Scope) {
        self.stale.set(true);
    }

    fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
        self.update();
    }

    fn focus(&self) {
        let cursor = self.context.selection.cursor();
        let rows = self.rows.borrow();
        let row = rows.iter().find(|(id, _)| Some(*id) == cursor).or(rows.first());
        if let Some((_, row)) = row {
            row.grab_focus();
        }
    }

    fn toolbar(&self) -> Vec<gtk::Widget> {
        match self.kind {
            ViewKind::Gantt | ViewKind::Calendar => vec![chip_button("Today").upcast()],
            _ => Vec::new(),
        }
    }

    fn commands(&self) -> Vec<Command> {
        if self.kind != ViewKind::Gantt {
            return Vec::new();
        }
        vec![Command::new("go-to-today", "Go to today", CommandGroup::Timeline, || {}).keys(&["t"])]
    }

    fn anchor(&self, task: TaskId) -> Option<(gtk::Widget, gtk::gdk::Rectangle)> {
        let rows = self.rows.borrow();
        let (_, row) = rows.iter().find(|(id, _)| *id == task)?;
        Some((row.clone().upcast(), gtk::gdk::Rectangle::new(24, 0, 1, row.height())))
    }

    fn position(&self) -> ui_kit::Position {
        ui_kit::Position { x: 0.0, y: self.root.vadjustment().value() }
    }

    fn restore(&self, position: ui_kit::Position) {
        let adjustment = self.root.vadjustment();
        // The list is laid out in the next frame; until then it has no height to scroll.
        glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
            adjustment.set_value(position.y);
        });
    }
}
