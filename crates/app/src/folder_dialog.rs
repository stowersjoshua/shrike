//! The small dialog that asks for the name of a folder and, for a new one, says where it is made.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use model::{FolderId, FolderKind};
use ui_kit::{LiveData, Pick, announce, folder_picker, places, pop_at};

/// What to ask.
#[derive(Clone, Debug)]
pub struct Question {
    pub heading: &'static str,
    /// What else happens, such as which tasks go into the folder.
    pub hint: String,
    /// The name to begin with.
    pub name: String,
    /// What the button says that saves it.
    pub save: &'static str,
    pub place: Place,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The folder stays where it is.
    Same,
    /// Where to make it. `None` if the user has to choose first.
    Below(Option<FolderId>),
}

/// A name without spaces around it, and the place if that was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub name: String,
    pub place: Option<FolderId>,
}

/// Whether the answer is stored. The dialog stays open if not.
pub type Stored = Pin<Box<dyn Future<Output = bool>>>;

struct Form {
    dialog: adw::Dialog,
    data: LiveData,
    name: adw::EntryRow,
    place: adw::ActionRow,
    icon: gtk::Image,
    trouble: gtk::Label,
    save: gtk::Button,
    asks_place: bool,
    chosen: Cell<Option<FolderId>>,
    busy: Cell<bool>,
    store: Box<dyn Fn(Answer) -> Stored>,
}

/// Opens the dialog. `store` gets the answer, and `closed` is called when the dialog is gone,
/// whether anything was stored or not.
pub fn ask(
    parent: &impl IsA<gtk::Widget>,
    data: &LiveData,
    question: &Question,
    store: impl Fn(Answer) -> Stored + 'static,
    closed: impl Fn() + 'static,
) {
    let form = Form::new(data, question, Box::new(store));
    // The dialog keeps the form alive until it is closed.
    let keep = RefCell::new(Some(form.clone()));
    form.dialog.connect_closed(move |_| {
        drop(keep.take());
        closed();
    });
    form.dialog.present(Some(parent));
    // A menu that is closing right now takes the focus along, and it would end up on Cancel.
    let weak = Rc::downgrade(&form);
    glib::idle_add_local_once(move || {
        if let Some(form) = weak.upgrade() {
            form.name.grab_focus();
        }
    });
}

impl Form {
    fn new(data: &LiveData, question: &Question, store: Box<dyn Fn(Answer) -> Stored>) -> Rc<Self> {
        let (asks_place, chosen) = match question.place {
            Place::Same => (false, None),
            Place::Below(place) => (true, place),
        };
        let name = adw::EntryRow::builder().title("Name").text(&question.name).build();
        name.set_widget_name("folder-name");
        let place = adw::ActionRow::builder()
            .title("Place")
            .use_markup(false)
            .subtitle_lines(0)
            .activatable(true)
            .visible(asks_place)
            .css_classes(["property"])
            .build();
        place.set_widget_name("folder-place");
        let icon = gtk::Image::builder().css_classes(["dim-icon"]).build();
        place.add_prefix(&icon);
        place.add_suffix(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let save =
            gtk::Button::builder().label(question.save).css_classes(["suggested-action"]).build();
        save.set_widget_name("folder-save");
        let trouble = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .visible(false)
            .css_classes(["error"])
            .build();
        let dialog = adw::Dialog::builder()
            .title(question.heading)
            .content_width(420)
            .default_widget(&save)
            .build();
        let form = Rc::new(Self {
            dialog,
            data: data.clone(),
            name,
            place,
            icon,
            trouble,
            save,
            asks_place,
            chosen: Cell::new(chosen),
            busy: Cell::new(false),
            store,
        });
        form.lay_out(&question.hint);
        form.connect();
        form.show();
        form
    }

    fn lay_out(&self, hint: &str) {
        let fields = adw::PreferencesGroup::new();
        fields.add(&self.name);
        fields.add(&self.place);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .css_classes(["folder-dialog"])
            .build();
        if !hint.is_empty() {
            let hint = gtk::Label::builder().label(hint).xalign(0.0).wrap(true).build();
            hint.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            content.append(&hint);
        }
        content.append(&fields);
        content.append(&self.trouble);
        let cancel = gtk::Button::with_label("Cancel");
        let dialog = self.dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
        let header = adw::HeaderBar::builder()
            .show_start_title_buttons(false)
            .show_end_title_buttons(false)
            .build();
        header.pack_start(&cancel);
        header.pack_end(&self.save);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&content)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .build();
        let page = adw::ToolbarView::builder().content(&scroller).build();
        page.add_top_bar(&header);
        self.dialog.set_child(Some(&page));
        adw::prelude::AdwDialogExt::set_focus(&self.dialog, Some(&self.name));
    }

    fn connect(self: &Rc<Self>) {
        let call = |run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(this) = weak.upgrade() {
                    run(&this);
                }
            }
        };
        let changed = call(|form| {
            form.trouble.set_visible(false);
            form.show();
        });
        self.name.connect_changed(move |_| changed());
        // Not by way of the default button, which GTK shows as pressed for a while first.
        let confirm = call(Self::confirm);
        self.name.connect_entry_activated(move |_| confirm());
        let confirm = call(Self::confirm);
        self.save.connect_clicked(move |_| confirm());
        let choose = call(Self::choose_place);
        self.place.connect_activated(move |_| choose());
    }

    /// The name without what is around it, unless nothing is left.
    fn given_name(&self) -> Option<String> {
        let name = self.name.text().trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    /// The place, unless somebody deleted it since it was chosen.
    fn chosen_place(&self) -> Option<FolderId> {
        self.chosen.get().filter(|id| self.data.catalog().folders.contains_key(id))
    }

    fn show(&self) {
        let catalog = self.data.catalog();
        let place = self.chosen_place().and_then(|id| catalog.folders.get(&id));
        let kind = place.map_or(&FolderKind::Folder, |folder| &folder.kind);
        self.icon.set_icon_name(Some(places::icon(kind)));
        self.place.set_subtitle(&match place {
            Some(folder) => places::path(&catalog, folder.id),
            None => "Choose a space or folder".to_owned(),
        });
        let is_complete = self.given_name().is_some() && (place.is_some() || !self.asks_place);
        self.save.set_sensitive(is_complete && !self.busy.get());
    }

    fn choose_place(self: &Rc<Self>) {
        let selected = self.chosen_place().into_iter().collect();
        let this = Rc::downgrade(self);
        let popover = folder_picker(&self.data.catalog(), selected, Pick::One, move |folders| {
            let Some(this) = this.upgrade() else { return };
            this.chosen.set(folders.first().copied());
            this.show();
            // The name is what is left to type, or Enter there creates the folder.
            let weak = Rc::downgrade(&this);
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    this.name.grab_focus_without_selecting();
                }
            });
        });
        popover.set_width_request(360);
        pop_at(&popover, &self.place, None);
    }

    fn confirm(self: &Rc<Self>) {
        if self.busy.get() {
            return;
        }
        let Some(name) = self.given_name() else {
            self.name.grab_focus();
            return;
        };
        let place = self.chosen_place();
        if self.asks_place && place.is_none() {
            self.show();
            self.choose_place();
            return;
        }
        self.busy.set(true);
        self.show();
        let stored = (self.store)(Answer { name, place });
        let this = self.clone();
        glib::spawn_future_local(async move {
            let is_stored = stored.await;
            this.busy.set(false);
            if is_stored {
                this.dialog.close();
                return;
            }
            // Why is in the message that is on screen already.
            let text = "That was not saved. What you typed is still here.";
            this.trouble.set_text(text);
            this.trouble.set_visible(true);
            announce(&this.trouble, text);
            this.show();
        });
    }
}
