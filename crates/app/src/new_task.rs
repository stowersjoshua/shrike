//! The dialog behind Ctrl+N: title, place, assignee and dates, all by keyboard.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use jiff::civil::Date;
use model::{Edit, EditBatch, Importance, MINUTES_PER_DAY, NewTask, Schedule, TaskId};
use ui_kit::{
    Chip, Draft, Edits, LiveData, Pick, date_picker, describe, folder_picker, format,
    person_picker, pop_at,
};

struct Form {
    dialog: adw::Dialog,
    title: gtk::Entry,
    chips: adw::WrapBox,
    create: gtk::Button,
    draft: RefCell<Draft>,
    due: RefCell<Option<Date>>,
    data: LiveData,
    edits: Edits,
}

/// Asks for a new task. `created` gets its id after it was stored.
pub fn show(
    parent: &impl IsA<gtk::Widget>,
    data: &LiveData,
    edits: &Edits,
    draft: Draft,
    created: impl Fn(TaskId) + 'static,
) {
    let title = gtk::Entry::builder()
        .placeholder_text("What needs to be done?")
        .text(&draft.title)
        .activates_default(true)
        .build();
    title.set_widget_name("new-task-title");
    describe::set_label(&title, "Title");
    let chips = adw::WrapBox::builder().child_spacing(6).line_spacing(6).build();
    let create = gtk::Button::builder()
        .label("Create")
        .css_classes(["suggested-action"])
        .sensitive(!draft.title.trim().is_empty())
        .build();
    create.set_widget_name("new-task-create");
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .css_classes(["new-task"])
        .build();
    content.append(&title);
    content.append(&chips);
    let header = adw::HeaderBar::builder().show_end_title_buttons(false).build();
    let cancel = gtk::Button::with_label("Cancel");
    header.pack_start(&cancel);
    header.pack_end(&create);
    let page = adw::ToolbarView::builder().content(&content).build();
    page.add_top_bar(&header);
    let dialog = adw::Dialog::builder()
        .title(if draft.parent.is_some() { "New subtask" } else { "New task" })
        .child(&page)
        .content_width(480)
        .default_widget(&create)
        .build();
    adw::prelude::AdwDialogExt::set_focus(&dialog, Some(&title));
    let due = draft.schedule.and_then(|schedule| schedule.due());
    let form = Rc::new(Form {
        dialog,
        title,
        chips,
        create,
        draft: RefCell::new(draft),
        due: RefCell::new(due),
        data: data.clone(),
        edits: edits.clone(),
    });
    form.show_chips();
    cancel.connect_clicked({
        let dialog = form.dialog.downgrade();
        move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        }
    });
    form.title.connect_changed({
        let create = form.create.clone();
        move |entry| create.set_sensitive(!entry.text().trim().is_empty())
    });
    let created = Rc::new(created);
    // The button keeps the form alive until the dialog is closed.
    let keep = Rc::new(RefCell::new(Some(form.clone())));
    form.dialog.connect_closed({
        let keep = keep.clone();
        move |_| drop(keep.take())
    });
    form.create.connect_clicked(move |_| {
        let form = keep.borrow().clone();
        if let Some(form) = form {
            form.create(created.clone());
        }
    });
    form.dialog.present(Some(parent));
}

impl Form {
    fn show_chips(self: &Rc<Self>) {
        while let Some(old) = self.chips.first_child() {
            self.chips.remove(&old);
        }
        let catalog = self.data.catalog();
        let today = self.data.clock().today();
        let draft = self.draft.borrow().clone();
        let folder = draft.folder.and_then(|id| catalog.folders.get(&id));
        let folder = folder.map_or("choose…".to_owned(), |folder| folder.title.clone());
        let people: Vec<_> = draft
            .assignees
            .iter()
            .filter_map(|id| catalog.contacts.get(id))
            .map(|contact| contact.name.as_str())
            .collect();
        let people = if people.is_empty() { "nobody".to_owned() } else { people.join(", ") };
        let due =
            self.due.borrow().map_or("no date".to_owned(), |due| format::near_date(due, today));
        type Open = fn(&Rc<Form>, &gtk::Widget);
        let chips: [(&str, String, Open); 3] = [
            ("In", folder, Self::choose_folder),
            ("Assignee", people, Self::choose_people),
            ("Due", due, Self::choose_due),
        ];
        for (label, value, open) in chips {
            let weak = Rc::downgrade(self);
            let chip = Chip::new(label, &value).on_click(move |chip| {
                if let Some(this) = weak.upgrade() {
                    open(&this, chip);
                }
            });
            self.chips.append(chip.widget());
        }
    }

    fn choose_folder(self: &Rc<Self>, chip: &gtk::Widget) {
        let selected = self.draft.borrow().folder.into_iter().collect();
        let this = self.clone();
        let popover = folder_picker(&self.data.catalog(), selected, Pick::One, move |folders| {
            this.draft.borrow_mut().folder = folders.first().copied();
            this.show_chips();
        });
        self.pop(&popover, chip);
    }

    fn choose_people(self: &Rc<Self>, chip: &gtk::Widget) {
        let selected = self.draft.borrow().assignees.clone();
        let this = self.clone();
        let popover = person_picker(&self.data.catalog(), selected, Pick::Many, move |people| {
            this.draft.borrow_mut().assignees = people.to_vec();
            this.show_chips();
        });
        self.pop(&popover, chip);
    }

    fn choose_due(self: &Rc<Self>, chip: &gtk::Widget) {
        let this = self.clone();
        let selected = *self.due.borrow();
        let popover = date_picker(self.data.clock(), selected, true, move |date| {
            this.due.replace(date);
            this.show_chips();
        });
        self.pop(&popover, chip);
    }

    /// The chips are replaced while a picker is open, so it hangs on their container.
    fn pop(&self, popover: &gtk::Popover, chip: &gtk::Widget) {
        let at = chip.compute_bounds(&self.chips).map(|b| {
            gtk::gdk::Rectangle::new(
                b.x() as i32,
                b.y() as i32,
                b.width() as i32,
                b.height() as i32,
            )
        });
        pop_at(popover, &self.chips, at);
    }

    fn create(self: &Rc<Self>, created: Rc<dyn Fn(TaskId)>) {
        let title = self.title.text().trim().to_owned();
        if title.is_empty() {
            return;
        }
        let draft = self.draft.borrow().clone();
        if draft.folder.is_none() && draft.parent.is_none() {
            // Wrike has no tasks without a place.
            if let Some(chip) = self.chips.first_child() {
                self.choose_folder(&chip);
            }
            return;
        }
        let schedule = match (*self.due.borrow(), draft.schedule) {
            (Some(due), Some(schedule)) if schedule.due() == Some(due) => schedule,
            // One day of work on the due date; Wrike corrects the duration if it is not one.
            (Some(due), _) => Schedule::Planned {
                start: due.at(9, 0, 0, 0),
                due: due.at(17, 0, 0, 0),
                duration: MINUTES_PER_DAY,
                work_on_weekends: false,
            },
            (None, _) => Schedule::UNSCHEDULED,
        };
        let task = NewTask {
            title: title.clone(),
            folder: draft.folder,
            parent: draft.parent,
            status: draft.status,
            schedule,
            assignees: draft.assignees,
            importance: Importance::Normal,
            description: String::new(),
        };
        self.create.set_sensitive(false);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let batch = EditBatch::one("Create task", Edit::CreateTask(task));
            match this.edits.submit_and_wait(format!("Created “{title}”"), batch).await {
                Some(ids) => {
                    this.dialog.close();
                    if let Some(id) = ids.first() {
                        created(*id);
                    }
                }
                // The dialog stays open with everything that was typed.
                None => this.create.set_sensitive(true),
            }
        });
    }
}
