//! The dialog for a new task, made for the keyboard: title, dates as text, and pickers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use model::{
    BackendError, ContactId, Edit, EditBatch, FolderId, Importance, NewTask, Schedule, StatusId,
    TaskId, replay,
};
use serde::{Deserialize, Serialize};
use ui_kit::{
    Draft, Edits, KeyHint, LiveData, Pick, Saving, describe, folder_picker, icon_button,
    person_picker, places, pop_at, status_picker,
};

use crate::dates::DatesForm;
use crate::editor::Editor;
use crate::parts::{Prop, Trouble, note};
use crate::properties::{contact, show_people, status_value, workflows};
use crate::task_picker::task_picker;

/// Where a half-written task is kept. One that began with a title from elsewhere, such as a
/// subtask, has a place of its own, or it would take the place of the other one.
fn draft_key(draft: &Draft) -> String {
    match draft.parent {
        _ if draft.title.trim().is_empty() => "draft/new-task".to_owned(),
        Some(parent) => format!("draft/new-task/{}", parent.0),
        None => "draft/new-task/titled".to_owned(),
    }
}

/// What was typed into a dialog that was closed without creating the task.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Unfinished {
    title: String,
    /// In Wrike's markup.
    description: String,
}

#[derive(Clone, Default)]
struct Choices {
    folder: Option<FolderId>,
    parent: Option<(TaskId, String)>,
    /// `None` is the default of the folder.
    status: Option<StatusId>,
    assignees: Vec<ContactId>,
}

struct Form {
    dialog: adw::Dialog,
    data: LiveData,
    edits: Edits,
    title: gtk::Entry,
    folder: Prop,
    parent: Prop,
    no_parent: gtk::Button,
    assignees: Prop,
    status: Prop,
    dates: DatesForm,
    description: Editor,
    placeholder: gtk::Label,
    another: gtk::CheckButton,
    /// "Created …", or that an unfinished task was brought back.
    news: gtk::Label,
    fresh: gtk::Button,
    trouble: Trouble,
    create: gtk::Button,
    choices: RefCell<Choices>,
    /// Whether something was typed that is not saved yet.
    typed: Cell<bool>,
    /// The title is one from last time, and did not have the focus since.
    brought_back: Cell<bool>,
    /// Where this one is kept until it is created.
    key: String,
    created: Box<dyn Fn(TaskId)>,
}

/// Asks for a new task. `created` gets the id of each one after it was stored.
pub fn new_task(
    parent: &impl IsA<gtk::Widget>,
    data: &LiveData,
    edits: &Edits,
    draft: Draft,
    created: impl Fn(TaskId) + 'static,
) {
    let form = Form::new(data, edits, draft, Box::new(created));
    form.dialog.present(Some(parent));
}

impl Form {
    fn new(data: &LiveData, edits: &Edits, draft: Draft, created: Box<dyn Fn(TaskId)>) -> Rc<Self> {
        crate::style();
        let key = draft_key(&draft);
        let title = gtk::Entry::builder()
            .placeholder_text("What needs to be done?")
            .text(&draft.title)
            // Makes the dialog as wide as this, unless the window is narrower.
            .max_width_chars(47)
            .css_classes(["detail-new-title"])
            .build();
        title.set_widget_name("new-task-title");
        describe::set_label(&title, "Title");
        let create =
            gtk::Button::builder().label("Create").css_classes(["suggested-action"]).build();
        create.set_widget_name("new-task-create");
        let cancel = gtk::Button::with_label("Cancel");
        let calendar = data.catalog().calendar.clone();
        let dates = DatesForm::new(
            draft.schedule.unwrap_or(Schedule::UNSCHEDULED),
            calendar,
            data.clock().today(),
        );
        let description = Editor::new(data, "Description", "new-task-description", true);
        let placeholder = gtk::Label::builder()
            .label("Description: “- ” starts a list, “[] ” a checklist")
            .xalign(0.0)
            .valign(gtk::Align::Start)
            .can_target(false)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dimmed", "detail-placeholder"])
            .build();
        let another = gtk::CheckButton::with_label("Create another");
        another.set_widget_name("new-task-another");
        let fresh = gtk::Button::builder()
            .label("Start Empty")
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .build();
        let news = note("");
        news.set_hexpand(true);
        let no_parent = icon_button("window-close-symbolic", "No parent task");

        let choices = Choices {
            folder: draft.folder,
            // Its title is on the way.
            parent: draft.parent.map(|id| (id, "…".to_owned())),
            status: draft.status,
            assignees: draft.assignees,
        };
        let heading = if draft.parent.is_some() { "New subtask" } else { "New task" };
        let dialog = adw::Dialog::builder()
            .title(heading)
            // An error or a longer description makes it taller.
            .follows_content_size(true)
            .default_widget(&create)
            .build();
        let form = Rc::new(Self {
            key,
            dialog,
            data: data.clone(),
            edits: edits.clone(),
            title,
            folder: Prop::button("Folder", "new-task-folder"),
            parent: Prop::button("Subtask of", "new-task-parent"),
            no_parent,
            assignees: Prop::button("Assignees", "new-task-assignees"),
            status: Prop::button("Status", "new-task-status"),
            dates,
            description,
            placeholder,
            another,
            news,
            fresh,
            trouble: Trouble::new(),
            create,
            choices: RefCell::new(choices),
            typed: Cell::new(false),
            brought_back: Cell::new(false),
            created,
        });
        form.lay_out(&cancel);
        form.connect(&cancel);
        form.show_choices();
        form.restore(draft.parent);
        form
    }

    fn lay_out(&self, cancel: &gtk::Button) {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .css_classes(["new-task", "detail-new"])
            .build();
        let news = gtk::Box::builder().spacing(8).build();
        news.append(&self.news);
        news.append(&self.fresh);
        self.news.bind_property("visible", &news, "visible").sync_create().build();
        self.news.set_visible(false);
        content.append(&news);
        content.append(&self.title);
        content.append(self.dates.widget());
        let rows = gtk::Box::new(gtk::Orientation::Vertical, 2);
        if let Some(line) = self.parent.value().parent().and_downcast::<gtk::Box>() {
            line.append(&self.no_parent);
        }
        for prop in [&self.folder, &self.assignees, &self.status, &self.parent] {
            rows.append(prop.widget());
        }
        content.append(&rows);
        let text = gtk::Overlay::builder()
            .child(self.description.view())
            .css_classes(["detail-composer"])
            .build();
        text.add_overlay(&self.placeholder);
        self.description.view().set_height_request(76);
        content.append(&text);
        let end = gtk::Box::builder().spacing(8).build();
        self.another.set_hexpand(true);
        end.append(&self.another);
        end.append(KeyHint::new("<Control>Return").widget());
        // Outside of what scrolls, so that an error is always on screen.
        let bottom = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["detail-new-end"])
            .build();
        bottom.append(self.trouble.widget());
        bottom.append(&end);

        let header = adw::HeaderBar::builder().show_end_title_buttons(false).build();
        header.pack_start(cancel);
        header.pack_end(&self.create);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&content)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .propagate_natural_height(true)
            .build();
        let page = adw::ToolbarView::builder().content(&scroller).build();
        page.add_top_bar(&header);
        page.add_bottom_bar(&bottom);
        self.dialog.set_child(Some(&page));
        adw::prelude::AdwDialogExt::set_focus(&self.dialog, Some(&self.title));
    }

    fn connect(self: &Rc<Self>, cancel: &gtk::Button) {
        cancel.connect_clicked({
            let dialog = self.dialog.downgrade();
            move |_| {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
            }
        });
        type Open = fn(&Rc<Form>, &gtk::Widget);
        let editors: [(&Prop, Open); 4] = [
            (&self.folder, Self::choose_folder),
            (&self.parent, Self::choose_parent),
            (&self.assignees, Self::choose_people),
            (&self.status, Self::choose_status),
        ];
        for (prop, open) in editors {
            let weak = Rc::downgrade(self);
            prop.on_click(move |at| {
                if let Some(this) = weak.upgrade() {
                    open(&this, at);
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.no_parent.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.choices.borrow_mut().parent = None;
                this.show_choices();
                this.parent.value().grab_focus();
            }
        });
        let weak = Rc::downgrade(self);
        self.fresh.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.empty();
                this.say(None, false);
            }
        });
        let weak = Rc::downgrade(self);
        self.title.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.changed();
            }
        });
        let weak = Rc::downgrade(self);
        // Not by way of the default button, which GTK shows as pressed for a while first.
        self.title.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(this) = weak.upgrade() {
                    this.create();
                }
            }
        });
        let focus = gtk::EventControllerFocus::new();
        focus.connect_enter(move |_| {
            let Some(this) = weak.upgrade().filter(|this| this.brought_back.take()) else { return };
            // GTK selects all of it right after this, and the next key would take its place.
            glib::idle_add_local_once(move || this.title.set_position(-1));
        });
        self.title.add_controller(focus);
        let weak = Rc::downgrade(self);
        self.description
            .on_change(move || {
                if let Some(this) = weak.upgrade() {
                    this.placeholder.set_visible(this.description.length() == 0);
                    this.changed();
                }
            })
            .tie(self.description.view());
        let weak = Rc::downgrade(self);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                && let Some(this) = weak.upgrade()
            {
                this.create();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.dialog.add_controller(keys);

        // The dialog keeps the form alive until it is closed.
        let keep = Rc::new(RefCell::new(Some(self.clone())));
        self.dialog.connect_closed({
            let keep = keep.clone();
            move |_| {
                if let Some(form) = keep.take() {
                    form.save();
                }
            }
        });
        // The window can go away with the dialog in it.
        let weak = Rc::downgrade(self);
        self.dialog.connect_unmap(move |_| {
            if let Some(form) = weak.upgrade() {
                form.save();
            }
        });
        self.create.connect_clicked(move |_| {
            let form = keep.borrow().clone();
            if let Some(form) = form {
                form.create();
            }
        });
        self.create.set_sensitive(!self.title.text().trim().is_empty());
    }

    // ---- What was not finished last time ----

    /// Brings back an unfinished task, and finds the title of the parent.
    fn restore(self: &Rc<Self>, parent: Option<TaskId>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            if let Some(id) = parent {
                let title = match this.data.backend().detail(id).await {
                    Ok(detail) => detail.task.title,
                    Err(_) => "Unknown task".to_owned(),
                };
                if let Some((now, name)) = &mut this.choices.borrow_mut().parent
                    && *now == id
                {
                    *name = title;
                }
                this.show_choices();
            }
            let saved = this.data.backend().load_local(this.key.clone()).await.ok().flatten();
            let saved: Unfinished =
                saved.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
            if this.typed.get() || saved == Unfinished::default() {
                return;
            }
            // A title from elsewhere is newer than the one that was saved.
            if this.title.text().trim().is_empty() {
                this.title.set_text(&saved.title);
                this.title.set_position(-1);
                this.brought_back.set(true);
            } else if saved.description.is_empty() {
                return;
            }
            this.description.set_markup(&saved.description);
            this.say(Some("Here is what you had not finished."), true);
        });
    }

    fn unfinished(&self) -> Unfinished {
        Unfinished {
            title: self.title.text().trim().to_owned(),
            description: self.description.markup(),
        }
    }

    fn changed(self: &Rc<Self>) {
        self.create.set_sensitive(!self.title.text().trim().is_empty());
        self.trouble.set(None);
        if self.typed.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(500), move || {
            if let Some(this) = weak.upgrade() {
                this.save();
            }
        });
    }

    fn save(&self) {
        // Nothing was typed, so nothing is different.
        if !self.typed.take() {
            return;
        }
        let Ok(text) = serde_json::to_string(&self.unfinished()) else { return };
        let reply = self.data.backend().save_local(self.key.clone(), text);
        let trouble = self.trouble.clone();
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            if let Err(error) = reply.await {
                tracing::error!(%error, "could not save an unfinished task");
                trouble.set(Some(&format!("What you typed is not saved yet: {error}.")));
                saving.failed(&error.to_string());
            }
        });
    }

    fn empty(&self) {
        self.title.set_text("");
        self.description.set_markup("");
        self.title.grab_focus();
    }

    fn say(&self, text: Option<&str>, fresh: bool) {
        self.news.set_text(text.unwrap_or_default());
        self.news.set_visible(text.is_some());
        self.fresh.set_visible(fresh);
    }

    // ---- Choices ----

    fn show_choices(&self) {
        let catalog = self.data.catalog();
        let choices = self.choices.borrow();
        match choices.folder.and_then(|id| catalog.folders.get(&id)) {
            Some(folder) => {
                let above = places::location(&catalog, folder.id);
                let text = if above.is_empty() {
                    folder.title.clone()
                } else {
                    format!("{above} / {}", folder.title)
                };
                self.folder.show_text(&text, false);
            }
            None => self.folder.show_text("Choose…", true),
        }
        match &choices.parent {
            Some((_, title)) => self.parent.show_text(title, false),
            None => self.parent.show_text("None", true),
        }
        self.no_parent.set_visible(choices.parent.is_some());
        let people: Vec<_> = choices.assignees.iter().map(|id| contact(&catalog, *id)).collect();
        show_people(&self.assignees, &people);
        let workflow = choices.folder.and_then(|id| catalog.workflow_of(id));
        let status = choices.status.or_else(|| catalog.default_status(workflow));
        match status.and_then(|id| catalog.statuses.get(&id)) {
            Some(status) => {
                self.status.show(&status_value(status.color, &status.name), &status.name);
            }
            None => self.status.show_text("Chosen by Wrike", true),
        }
    }

    fn choose_folder(self: &Rc<Self>, at: &gtk::Widget) {
        let selected = self.choices.borrow().folder.into_iter().collect();
        let this = self.clone();
        let popover = folder_picker(&self.data.catalog(), selected, Pick::One, move |folders| {
            let catalog = this.data.catalog();
            {
                let mut choices = this.choices.borrow_mut();
                choices.folder = folders.first().copied();
                // A status of another workflow means nothing in the new folder.
                let possible = workflows(&catalog, folders, None);
                let status = choices.status.and_then(|id| catalog.statuses.get(&id));
                if status.is_some_and(|status| !possible.contains(&status.workflow)) {
                    choices.status = None;
                }
            }
            this.trouble.set(None);
            this.show_choices();
        });
        popover.set_width_request(360);
        pop_at(&popover, at, None);
    }

    fn choose_parent(self: &Rc<Self>, at: &gtk::Widget) {
        let this = self.clone();
        let popover =
            task_picker(&self.data, "Find a parent task", Vec::new(), move |id, title| {
                this.choices.borrow_mut().parent = Some((id, title.to_owned()));
                this.trouble.set(None);
                this.show_choices();
            });
        pop_at(&popover, at, None);
    }

    fn choose_people(self: &Rc<Self>, at: &gtk::Widget) {
        let selected = self.choices.borrow().assignees.clone();
        let this = self.clone();
        let popover = person_picker(&self.data.catalog(), selected, Pick::Many, move |people| {
            this.choices.borrow_mut().assignees = people.to_vec();
            this.show_choices();
        });
        pop_at(&popover, at, None);
    }

    fn choose_status(self: &Rc<Self>, at: &gtk::Widget) {
        let catalog = self.data.catalog();
        let choices = self.choices.borrow().clone();
        let folders: Vec<_> = choices.folder.into_iter().collect();
        let workflows = workflows(&catalog, &folders, choices.status);
        let default = catalog.default_status(workflows.first().copied());
        let selected = choices.status.or(default).into_iter().collect();
        let this = self.clone();
        let popover = status_picker(&catalog, &workflows, selected, Pick::One, move |statuses| {
            let chosen = statuses.first().copied();
            this.choices.borrow_mut().status = chosen.filter(|id| Some(*id) != default);
            this.show_choices();
        });
        pop_at(&popover, at, None);
    }

    // ---- Creating ----

    fn create(self: &Rc<Self>) {
        if !self.create.is_sensitive() {
            self.title.grab_focus();
            return;
        }
        let schedule = match self.dates.schedule() {
            Ok(schedule) => schedule,
            // The reason is next to the field.
            Err(_) => return,
        };
        let title = self.title.text().trim().to_owned();
        let choices = self.choices.borrow().clone();
        let edit = Edit::CreateTask(NewTask {
            title: title.clone(),
            folder: choices.folder,
            parent: choices.parent.map(|(id, _)| id),
            status: choices.status,
            schedule,
            assignees: choices.assignees,
            importance: Importance::Normal,
            description: self.description.markup(),
            place: None,
        });
        if let Err(BackendError::Invalid(why)) = replay::check(&edit) {
            self.trouble.set(Some(&why));
            self.folder.value().grab_focus();
            return;
        }
        self.create.set_sensitive(false);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let batch = EditBatch::one("Create task", edit);
            let ids = this.edits.submit_and_wait(format!("Created “{title}”"), batch).await;
            let Some(ids) = ids else {
                // The dialog stays open with everything that was typed.
                this.create.set_sensitive(true);
                this.trouble.set(Some("The task was not saved. Nothing you typed is lost."));
                return;
            };
            this.empty();
            this.save();
            if this.another.is_active() {
                this.say(Some(&format!("Created “{title}”")), false);
            } else {
                this.dialog.close();
            }
            if let Some(id) = ids.first() {
                (this.created)(*id);
            }
        });
    }
}
