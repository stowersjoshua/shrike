//! Subtasks: tick them off, open them, add new ones.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{
    Catalog, Contact, Edit, EditBatch, Importance, NewTask, Schedule, StatusGroup, Task,
    TaskDetail, TaskId,
};
use ui_kit::{Avatars, Draft, SpellChecker, describe, format};

use crate::cx::{Cx, toggled_status};
use crate::parts::{Section, Shown, arrange, link_button};
use crate::properties::contact;

pub(crate) struct Subtasks(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    section: Section,
    list: gtk::Box,
    entry: gtk::Entry,
    rows: RefCell<HashMap<TaskId, Row>>,
    filling: Cell<bool>,
}

struct Row {
    root: gtk::Box,
    shown: Shown<Line>,
}

#[derive(Clone, Debug, PartialEq)]
struct Line {
    title: String,
    group: StatusGroup,
    status: String,
    due: String,
    late: bool,
    people: Vec<Contact>,
}

impl Subtasks {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let section = Section::new("Subtasks", "detail-subtasks");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let entry = gtk::Entry::builder()
            .placeholder_text("Add a subtask")
            .css_classes(["detail-add-line"])
            .build();
        entry.set_widget_name("detail-add-subtask");
        describe::set_label(&entry, "Add a subtask");
        SpellChecker::watch_entry(&entry, cx.view.data.spelling());
        section.body().append(&list);
        section.body().append(&entry);
        let this = Rc::new(Inner {
            cx: cx.clone(),
            section,
            list,
            entry,
            rows: RefCell::default(),
            filling: Cell::new(false),
        });
        let more = this.section.action(
            "document-new-symbolic",
            "New subtask with details",
            "detail-new-subtask",
        );
        more.connect_clicked({
            let weak = Rc::downgrade(&this);
            move |_| {
                let Some(this) = weak.upgrade() else { return };
                let title = this.entry.text().trim().to_owned();
                let draft = Draft { parent: this.cx.task(), title, ..Draft::default() };
                this.cx.view.navigate.new_task(draft);
            }
        });
        let weak = Rc::downgrade(&this);
        this.entry.connect_activate(move |_| {
            if let Some(this) = weak.upgrade() {
                this.create();
            }
        });
        let weak = Rc::downgrade(&this);
        this.entry.connect_changed(move |entry| {
            if let Some(this) = weak.upgrade()
                && let Some(task) = this.cx.task()
                && !this.filling.get()
            {
                let text = entry.text().to_string();
                this.cx.drafts.change(task, |drafts| drafts.subtask = text);
            }
        });
        Self(this)
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.section.widget()
    }

    pub(crate) fn add(&self) {
        self.0.entry.grab_focus();
    }

    /// Another task will be shown. What was typed is in the drafts already.
    pub(crate) fn leave(&self) {
        self.set_draft("");
    }

    /// Another task is shown: put its half-written subtask in place.
    pub(crate) fn set_draft(&self, text: &str) {
        if self.0.entry.text() != text {
            self.0.filling.set(true);
            self.0.entry.set_text(text);
            self.0.filling.set(false);
        }
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        let this = &self.0;
        let catalog = this.cx.catalog();
        let mut wanted = Vec::new();
        let mut done = 0;
        for task in &detail.subtasks {
            let line = this.line(&catalog, task);
            done += usize::from(line.group == StatusGroup::Completed);
            let mut rows = this.rows.borrow_mut();
            let row = rows.entry(task.id).or_insert_with(|| Row {
                root: gtk::Box::builder().spacing(4).css_classes(["detail-row"]).build(),
                shown: Shown::new(),
            });
            if row.shown.set(line.clone()) {
                this.fill(&row.root, task, &line);
            }
            wanted.push(row.root.clone().upcast());
        }
        arrange(&this.list, &wanted);
        this.rows.borrow_mut().retain(|id, _| detail.subtasks.iter().any(|task| task.id == *id));
        this.section.set_count(&match detail.subtasks.len() {
            0 => String::new(),
            all => format!("{done} of {all} completed"),
        });
    }
}

impl Inner {
    fn line(&self, catalog: &Catalog, task: &Task) -> Line {
        let today = self.cx.today();
        let status = catalog.statuses.get(&task.status);
        let group = catalog.status_group(task.status);
        let due = task.schedule.due();
        Line {
            title: task.title.clone(),
            group,
            status: status.map_or("Unknown status", |status| &status.name).to_owned(),
            due: due.map(|due| format::short_date(due, today)).unwrap_or_default(),
            late: group == StatusGroup::Active && due.is_some_and(|due| due < today),
            people: task.assignees.iter().map(|id| contact(catalog, *id)).collect(),
        }
    }

    fn fill(self: &Rc<Self>, root: &gtk::Box, task: &Task, line: &Line) {
        let focused = root.focus_child().is_some();
        while let Some(old) = root.first_child() {
            root.remove(&old);
        }
        let (id, title) = (task.id, line.title.clone());
        let tick = gtk::CheckButton::builder()
            .active(line.group == StatusGroup::Completed)
            .valign(gtk::Align::Center)
            .tooltip_text(&line.status)
            .build();
        describe::set_label(&tick, &format!("Complete {title}"));
        let (cx, status) = (self.cx.clone(), task.status);
        tick.connect_toggled(move |tick| {
            let catalog = cx.catalog();
            let Some(new) = toggled_status(&catalog, status) else { return };
            let name = catalog.statuses.get(&new).map(|s| s.name.as_str()).unwrap_or_default();
            cx.submit(format!("“{title}” moved to {name}"), Edit::SetStatus(id, new));
            // One edit per click, until the answer brings a new row.
            tick.set_sensitive(false);
        });
        root.append(&tick);
        let open = link_button(&line.title);
        if line.group != StatusGroup::Active {
            open.add_css_class("dimmed");
        }
        let cx = self.cx.clone();
        open.connect_clicked(move |_| cx.view.navigate.open_task(id));
        root.append(&open);
        if !line.due.is_empty() {
            let due = gtk::Label::builder().label(&line.due).css_classes(["caption"]).build();
            due.add_css_class(if line.late { "error" } else { "dimmed" });
            if line.late {
                due.set_tooltip_text(Some("Overdue"));
            }
            root.append(&due);
        }
        let people = Avatars::new();
        people.set_people(line.people.clone());
        root.append(&people);
        if focused {
            tick.grab_focus();
        }
    }

    fn create(self: &Rc<Self>) {
        let title = self.entry.text().trim().to_owned();
        let Some(parent) = self.cx.task().filter(|_| !title.is_empty()) else { return };
        let task = NewTask {
            title: title.clone(),
            folder: None,
            parent: Some(parent),
            status: None,
            schedule: Schedule::UNSCHEDULED,
            assignees: Vec::new(),
            importance: Importance::Normal,
            description: String::new(),
            place: None,
        };
        let batch = EditBatch::one("Add subtask", Edit::CreateTask(task));
        let stored = self.cx.view.edits.submit_and_wait(format!("Added “{title}”"), batch);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let stored = stored.await;
            // Typing may have gone on, or another task may be shown; only what was stored goes.
            if stored.is_some() {
                if this.cx.task() == Some(parent) && this.entry.text().trim() == title {
                    this.entry.set_text("");
                } else {
                    this.cx.drafts.change(parent, |drafts| {
                        if drafts.subtask.trim() == title {
                            drafts.subtask.clear();
                        }
                    });
                }
            }
        });
    }
}
