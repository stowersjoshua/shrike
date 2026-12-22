//! Status, assignees, dates, importance, folders and parents.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use model::{
    Catalog, Color, Contact, ContactId, Edit, FolderId, Importance, Schedule, StatusId, TaskDetail,
    TaskId, WorkflowId,
};
use ui_kit::{
    Avatars, Chip, Pick, Swatch, folder_picker, format, importance_picker, importance_text,
    person_picker, places, pop_at, status_picker,
};

use crate::cx::Cx;
use crate::dates::dates_popover;
use crate::parts::{Prop, Shown, value_label};
use crate::task_picker::task_picker;

/// More people than this are counted instead of named.
const NAMED_PEOPLE: usize = 5;

pub(crate) struct Properties(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    root: gtk::Box,
    status: Prop,
    assignees: Prop,
    dates: Prop,
    importance: Prop,
    folders: Prop,
    parents: Prop,
    shown_status: Shown<(Color, String)>,
    shown_assignees: Shown<Vec<Contact>>,
    shown_dates: Shown<Schedule>,
    shown_importance: Shown<Importance>,
    shown_folders: Shown<Vec<(FolderId, String, String, bool)>>,
    shown_parents: Shown<Vec<(TaskId, String, bool)>>,
}

impl Properties {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let this = Inner {
            cx: cx.clone(),
            status: Prop::button("Status", "detail-status"),
            assignees: Prop::button("Assignees", "detail-assignees"),
            dates: Prop::button("Dates", "detail-dates"),
            importance: Prop::button("Importance", "detail-importance"),
            folders: Prop::parts("Folders", "detail-folders"),
            parents: Prop::parts("Subtask of", "detail-parents"),
            shown_status: Shown::new(),
            shown_assignees: Shown::new(),
            shown_dates: Shown::new(),
            shown_importance: Shown::new(),
            shown_folders: Shown::new(),
            shown_parents: Shown::new(),
            root,
        };
        for prop in [
            &this.status,
            &this.assignees,
            &this.dates,
            &this.importance,
            &this.folders,
            &this.parents,
        ] {
            this.root.append(prop.widget());
        }
        let this = Self(Rc::new(this));
        type Open = fn(&Rc<Inner>, &gtk::Widget);
        let editors: [(&Prop, Open); 4] = [
            (&this.0.status, Inner::choose_status),
            (&this.0.assignees, Inner::choose_assignees),
            (&this.0.dates, Inner::choose_dates),
            (&this.0.importance, Inner::choose_importance),
        ];
        for (prop, open) in editors {
            let weak = Rc::downgrade(&this.0);
            prop.on_click(move |at| {
                if let Some(this) = weak.upgrade() {
                    open(&this, at);
                }
            });
        }
        this
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    pub(crate) fn status_problems(&self) -> &gtk::Box {
        self.0.status.problems()
    }

    pub(crate) fn assignee_problems(&self) -> &gtk::Box {
        self.0.assignees.problems()
    }

    pub(crate) fn date_problems(&self) -> &gtk::Box {
        self.0.dates.problems()
    }

    pub(crate) fn importance_problems(&self) -> &gtk::Box {
        self.0.importance.problems()
    }

    pub(crate) fn folder_problems(&self) -> &gtk::Box {
        self.0.folders.problems()
    }

    pub(crate) fn parent_problems(&self) -> &gtk::Box {
        self.0.parents.problems()
    }

    pub(crate) fn add_folder(&self) {
        self.0.add_folder(self.0.folders.value());
    }

    pub(crate) fn add_parent(&self) {
        self.0.add_parent(self.0.parents.value());
    }

    pub(crate) fn focus(&self) {
        self.0.status.value().grab_focus();
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        let this = &self.0;
        let catalog = this.cx.catalog();
        let task = &detail.task;

        let status = catalog.statuses.get(&task.status);
        let status = status.map_or((Color::NEUTRAL, "Unknown status".to_owned()), |status| {
            (status.color, status.name.clone())
        });
        if this.shown_status.set(status.clone()) {
            this.status.show(&status_value(status.0, &status.1), &status.1);
        }

        let people: Vec<_> = task.assignees.iter().map(|id| contact(&catalog, *id)).collect();
        if this.shown_assignees.set(people.clone()) {
            show_people(&this.assignees, &people);
        }

        if this.shown_dates.set(task.schedule) {
            let text = format::schedule(&task.schedule, this.cx.today());
            this.dates.show_text(&text, task.schedule.due().is_none());
        }

        if this.shown_importance.set(task.importance) {
            let text = importance_text(task.importance);
            this.importance.show_text(text, task.importance == Importance::Normal);
        }

        // Wrike has no tasks without a place, so the last one cannot be taken away.
        let places = task.folders.len() + task.parents.len();
        let folders: Vec<_> = task
            .folders
            .iter()
            .map(|id| {
                let title = catalog.folders.get(id).map(|folder| folder.title.clone());
                let title = title.unwrap_or_else(|| "Folder you cannot see".to_owned());
                (*id, title, places::location(&catalog, *id), places > 1)
            })
            .collect();
        if this.shown_folders.set(folders.clone()) {
            this.show_folders(&folders);
        }

        let parents: Vec<_> = detail
            .parents
            .iter()
            .map(|parent| (parent.id, parent.title.clone(), places > 1))
            .collect();
        if this.shown_parents.set(parents.clone()) {
            this.show_parents(&parents);
        }
    }
}

impl Inner {
    fn show_folders(self: &Rc<Self>, folders: &[(FolderId, String, String, bool)]) {
        let mut parts = Vec::new();
        for (id, title, location, removable) in folders {
            let (id, cx) = (*id, self.cx.clone());
            let chip = Chip::new("", title).on_click(move |_| {
                cx.view.navigate.open_scope(model::Scope::Folder(id), None);
            });
            let chip = if *removable {
                let (cx, title) = (self.cx.clone(), title.clone());
                chip.on_remove(move || {
                    if let Some(task) = cx.task() {
                        cx.submit(format!("Removed from {title}"), Edit::RemoveFolder(task, id));
                    }
                })
            } else {
                chip
            };
            let place =
                if location.is_empty() { title.clone() } else { format!("{location} / {title}") };
            chip.widget().set_tooltip_text(Some(&place));
            parts.push(chip.widget().clone());
        }
        parts.push(self.add_button("Add to a folder", "detail-add-folder", Self::add_folder));
        self.folders.show_parts(&parts);
    }

    fn show_parents(self: &Rc<Self>, parents: &[(TaskId, String, bool)]) {
        let mut parts = Vec::new();
        for (id, title, removable) in parents {
            let (id, cx) = (*id, self.cx.clone());
            let chip = Chip::new("", title).on_click(move |_| cx.view.navigate.open_task(id));
            let chip = if *removable {
                let (cx, title) = (self.cx.clone(), title.clone());
                chip.on_remove(move || {
                    if let Some(task) = cx.task() {
                        let done = format!("No longer a subtask of “{title}”");
                        cx.submit(done, Edit::RemoveParent(task, id));
                    }
                })
            } else {
                chip
            };
            parts.push(chip.widget().clone());
        }
        parts.push(self.add_button("Add a parent task", "detail-add-parent", Self::add_parent));
        self.parents.show_parts(&parts);
    }

    fn add_button(
        self: &Rc<Self>,
        label: &str,
        id: &str,
        open: fn(&Rc<Self>, &gtk::Widget),
    ) -> gtk::Widget {
        let button = ui_kit::icon_button("list-add-symbolic", label);
        button.add_css_class("detail-add");
        button.set_widget_name(id);
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                open(&this, button.upcast_ref());
            }
        });
        button.upcast()
    }

    fn choose_status(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let (task, status) = (detail.task.id, detail.task.status);
        let catalog = self.cx.catalog();
        let cx = self.cx.clone();
        let workflows = workflows(&catalog, &detail.task.folders, Some(status));
        let popover =
            status_picker(&catalog, &workflows, vec![status], Pick::One, move |statuses| {
                let Some(new) = statuses.first().filter(|new| **new != status) else { return };
                let catalog = cx.catalog();
                let name = catalog.statuses.get(new).map(|s| s.name.as_str()).unwrap_or_default();
                cx.submit(format!("Moved to {name}"), Edit::SetStatus(task, *new));
            });
        pop_at(&popover, at, None);
    }

    fn choose_assignees(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let task = detail.task.id;
        let cx = self.cx.clone();
        let popover = person_picker_with(
            &self.cx.catalog(),
            detail.task.assignees.clone(),
            move |who, name, on| {
                if on {
                    cx.submit(format!("Assigned to {name}"), Edit::AddAssignee(task, who));
                } else {
                    let done = format!("No longer assigned to {name}");
                    cx.submit(done, Edit::RemoveAssignee(task, who));
                }
            },
        );
        pop_at(&popover, at, None);
    }

    fn choose_dates(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let task = detail.task.id;
        let cx = self.cx.clone();
        let calendar = self.cx.catalog().calendar.clone();
        let current = {
            let cx = self.cx.clone();
            move || Some(cx.detail().filter(|now| now.task.id == task)?.task.schedule)
        };
        let (old, today) = (detail.task.schedule, self.cx.today());
        let popover = dates_popover(old, calendar, today, current, move |schedule| {
            let dates = format::schedule(&schedule, cx.today());
            cx.submit(format!("Dates: {dates}"), Edit::SetSchedule(task, schedule));
        });
        pop_at(&popover, at, None);
    }

    fn choose_importance(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let (task, old) = (detail.task.id, detail.task.importance);
        let cx = self.cx.clone();
        let popover = importance_picker(vec![old], Pick::One, move |chosen| {
            if let Some(new) = chosen.first().filter(|new| **new != old) {
                let done = format!("Importance: {}", importance_text(*new));
                cx.submit(done, Edit::SetImportance(task, *new));
            }
        });
        pop_at(&popover, at, None);
    }

    fn add_folder(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let task = detail.task.id;
        let known = detail.task.folders.clone();
        let cx = self.cx.clone();
        // The ones that hold the task already are ticked, and choosing one again does nothing.
        let popover = folder_picker(&self.cx.catalog(), known.clone(), Pick::One, move |folders| {
            let Some(new) = folders.first().filter(|new| !known.contains(new)) else { return };
            let catalog = cx.catalog();
            let title = catalog.folders.get(new).map(|f| f.title.as_str()).unwrap_or_default();
            cx.submit(format!("Added to {title}"), Edit::AddFolder(task, *new));
        });
        popover.set_width_request(330);
        pop_at(&popover, at, None);
    }

    fn add_parent(self: &Rc<Self>, at: &gtk::Widget) {
        let Some(detail) = self.cx.detail() else { return };
        let task = detail.task.id;
        let mut without = vec![task];
        without.extend(&detail.task.parents);
        without.extend(detail.subtasks.iter().map(|task| task.id));
        let cx = self.cx.clone();
        let popover =
            task_picker(self.cx.data(), "Find a parent task", without, move |parent, title| {
                cx.submit(format!("Now a subtask of “{title}”"), Edit::AddParent(task, parent));
            });
        pop_at(&popover, at, None);
    }
}

/// The workflows a task may use: the ones of its folders, and the one it is in.
pub(crate) fn workflows(
    catalog: &Catalog,
    folders: &[FolderId],
    status: Option<StatusId>,
) -> Vec<WorkflowId> {
    let mut found: Vec<WorkflowId> = Vec::new();
    let of_folders = folders.iter().filter_map(|id| catalog.workflow_of(*id));
    let of_status = status.and_then(|id| catalog.statuses.get(&id)).map(|s| s.workflow);
    for workflow in of_folders.chain(of_status) {
        if !found.contains(&workflow) {
            found.push(workflow);
        }
    }
    if found.is_empty() {
        // Nothing is known about the place; Wrike's default workflow is the oldest one.
        found.extend(catalog.workflows.keys().min().copied());
    }
    found
}

/// Somebody who is not in the catalog is shown all the same.
pub(crate) fn contact(catalog: &Catalog, id: ContactId) -> Contact {
    catalog.contacts.get(&id).cloned().unwrap_or_else(|| Contact {
        id,
        name: "Unknown person".to_owned(),
        initials: "?".to_owned(),
        mention_key: String::new(),
        is_group: false,
        active: false,
    })
}

pub(crate) fn status_value(color: Color, name: &str) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    line.append(&Swatch::new(color));
    line.append(&value_label(name, false));
    line
}

/// Shows people as "avatar name", wrapped, with a count when there are many.
pub(crate) fn show_people(prop: &Prop, people: &[Contact]) {
    if people.is_empty() {
        prop.show_text("Nobody", true);
        return;
    }
    let list = gtk::Box::new(gtk::Orientation::Vertical, 4);
    // One more is better than "and 1 more".
    let named = if people.len() <= NAMED_PEOPLE + 1 { people.len() } else { NAMED_PEOPLE };
    for person in &people[..named] {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        line.append(&Avatars::for_contact(person));
        line.append(&value_label(&person.name, false));
        list.append(&line);
    }
    if named < people.len() {
        list.append(&value_label(&format!("and {} more", people.len() - named), true));
    }
    let names: Vec<_> = people.iter().map(|person| person.name.as_str()).collect();
    prop.show(&list, &names.join(", "));
}

/// A person picker that reports each change instead of the whole selection, because "add this
/// person" cannot overwrite what a colleague changed meanwhile.
pub(crate) fn person_picker_with(
    catalog: &Arc<Catalog>,
    selected: Vec<ContactId>,
    on_change: impl Fn(ContactId, &str, bool) + 'static,
) -> gtk::Popover {
    let before = RefCell::new(selected.clone());
    let names = catalog.clone();
    person_picker(catalog, selected, Pick::Many, move |now| {
        let before = before.replace(now.to_vec());
        let name = |id: &ContactId| contact(&names, *id).name;
        for gone in before.iter().filter(|id| !now.contains(id)) {
            on_change(*gone, &name(gone), false);
        }
        for new in now.iter().filter(|id| !before.contains(id)) {
            on_change(*new, &name(new), true);
        }
    })
}
