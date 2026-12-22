//! The description: read block by block, tick its boxes, and edit it as rich text.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use markup::Document;
use model::{Edit, TaskDetail, TaskId};
use ui_kit::{KeyHint, describe, icon_button, pop_at};

use crate::composer::mention_button;
use crate::cx::Cx;
use crate::drafts::DescriptionDraft;
use crate::editor::{Editor, Format, Shape};
use crate::parts::{Section, Shown, ask_text, clear, note};
use crate::render;

pub(crate) struct Description(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    section: Section,
    edit: gtk::Button,
    reader: gtk::Box,
    shown: Shown<String>,
    /// What Wrike has, with the boxes that were just ticked.
    source: RefCell<String>,
    task: Cell<Option<TaskId>>,
    /// Ticks that are being stored. What is read meanwhile can be older than they are.
    ticking: RefCell<Rc<Cell<u32>>>,
    editing: RefCell<Option<Editing>>,
}

/// An editor that is open.
#[derive(Clone)]
struct Editing {
    task: TaskId,
    editor: Editor,
    /// The description it started from.
    base: Rc<RefCell<String>>,
    /// Says that Wrike has another description by now.
    news: gtk::Box,
    save: gtk::Button,
    cancel: gtk::Button,
}

impl Editing {
    /// Whether there is nothing to save.
    fn is_untouched(&self) -> bool {
        self.editor.markup() == normal(&self.base.borrow())
    }
}

impl Description {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let section = Section::new("Description", "detail-description");
        let edit = section.action(
            "document-edit-symbolic",
            "Edit the description",
            "detail-edit-description",
        );
        let reader = gtk::Box::new(gtk::Orientation::Vertical, 6);
        section.body().append(&reader);
        let this = Rc::new(Inner {
            cx: cx.clone(),
            section,
            edit,
            reader,
            shown: Shown::new(),
            source: RefCell::default(),
            task: Cell::new(None),
            ticking: RefCell::default(),
            editing: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        this.edit.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.start(None);
            }
        });
        Self(this)
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.section.widget()
    }

    pub(crate) fn problems(&self) -> &gtk::Box {
        self.0.section.problems()
    }

    /// Opens the editor, or says why there is none.
    pub(crate) fn edit(&self) {
        if self.0.edit.is_visible() {
            self.0.start(None);
        }
    }

    /// Another task will be shown. An open editor hands its text to the drafts.
    pub(crate) fn leave(&self) {
        self.flush();
        self.0.close();
        self.0.task.set(None);
        self.0.source.take();
        self.0.ticking.take();
        self.0.shown.forget();
    }

    pub(crate) fn flush(&self) {
        let editing = self.0.editing.borrow().clone();
        if let Some(editing) = editing {
            editing.editor.flush();
        }
    }

    /// Goes on with an edit that was not finished.
    pub(crate) fn set_draft(&self, draft: Option<DescriptionDraft>) {
        if let Some(draft) = draft
            && self.0.editing.borrow().is_none()
        {
            self.0.start(Some(draft));
        }
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        let this = &self.0;
        let same = this.task.replace(Some(detail.task.id)) == Some(detail.task.id);
        if same && this.ticking.borrow().get() > 0 {
            // The answer to the tick brings another update.
            return;
        }
        this.source.replace(detail.description.clone());
        if this.shown.set(detail.description.clone()) {
            this.show();
        }
        let editing = this.editing.borrow().clone();
        if let Some(editing) = editing {
            this.follow(&editing);
        }
    }
}

impl Inner {
    fn show(self: &Rc<Self>) {
        // Boxes that are ticked with the keyboard keep the focus.
        let focus = self.reader.root().and_then(|root| root.focus());
        let focus = focus.filter(|focus| focus.is_ancestor(&self.reader));
        let ticks = |root: &gtk::Box| {
            let mut found = Vec::new();
            find_ticks(root.upcast_ref(), &mut found);
            found
        };
        let focused = focus.and_then(|focus| ticks(&self.reader).iter().position(|t| *t == focus));

        clear(&self.reader);
        let source = self.source.borrow().clone();
        let document = Document::parse(&source);
        let editable = document.is_fully_editable();
        self.edit.set_visible(editable);
        if document.preview(1).is_empty() && document.blocks.is_empty() {
            let add = gtk::Button::builder()
                .label("Add a description")
                .halign(gtk::Align::Start)
                .css_classes(["flat", "detail-more"])
                .build();
            add.set_widget_name("detail-add-description");
            let weak = Rc::downgrade(self);
            add.connect_clicked(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.start(None);
                }
            });
            self.reader.append(&add);
            return;
        }
        let weak = Rc::downgrade(self);
        let on_check: render::OnCheck = Rc::new(move |index, checked| {
            if let Some(this) = weak.upgrade() {
                this.tick(index, checked);
            }
        });
        self.reader.append(&render::document(&document, Some(on_check)));
        if !editable {
            let line = gtk::Box::builder().spacing(8).css_classes(["detail-fixed"]).build();
            let why = note(
                "Some parts have a format that this application does not know. They are kept as \
                 they are, so this text is edited in Wrike.",
            );
            why.set_hexpand(true);
            let open = gtk::Button::builder()
                .label("Edit in Wrike")
                .action_name("win.open-in-wrike")
                .valign(gtk::Align::Center)
                .build();
            open.set_widget_name("detail-description-in-wrike");
            line.append(&why);
            line.append(&open);
            self.reader.append(&line);
        }
        if let Some(tick) = focused.and_then(|at| ticks(&self.reader).get(at).cloned()) {
            tick.grab_focus();
        }
    }

    /// Changes one box in the markup and leaves everything else as Wrike wrote it.
    fn tick(self: &Rc<Self>, index: usize, checked: bool) {
        let Some(task) = self.task.get() else { return };
        // The next tick can come before this one has made the round trip.
        let changed = markup::set_checkbox(&self.source.borrow(), index, checked);
        let Some(changed) = changed else { return };
        self.source.replace(changed.clone());
        self.shown.set(changed.clone());
        let ticking = self.ticking.borrow().clone();
        ticking.set(ticking.get() + 1);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let done = if checked { "Item ticked" } else { "Item cleared" };
            let stored = this.cx.store(done, Edit::SetDescription(task, changed)).await;
            ticking.set(ticking.get() - 1);
            if this.task.get() == Some(task) {
                if !stored && let Some(detail) = this.cx.detail() {
                    this.source.replace(detail.description.clone());
                }
                this.show();
            }
        });
    }

    fn start(self: &Rc<Self>, draft: Option<DescriptionDraft>) {
        let Some(task) = self.task.get().or(self.cx.task()) else { return };
        if let Some(editing) = self.editing.borrow().as_ref() {
            editing.editor.view().grab_focus();
            return;
        }
        let resumed = draft.is_some();
        let draft = draft.unwrap_or_else(|| {
            let base = self.source.borrow().clone();
            DescriptionDraft { markup: base.clone(), base }
        });
        let editor = Editor::new(self.cx.data(), "Description", "detail-description-editor", true);
        editor.set_markup(&draft.markup);
        let base = Rc::new(RefCell::new(draft.base));
        let drafts = self.cx.drafts.clone();
        editor
            .on_pause({
                let (weak, base) = (Rc::downgrade(self), base.clone());
                move || {
                    let Some(this) = weak.upgrade() else { return };
                    let editing = this.editing.borrow().clone();
                    let Some(editing) = editing.filter(|editing| editing.task == task) else {
                        return;
                    };
                    let markup = editing.editor.markup();
                    let base = base.borrow().clone();
                    let changed = markup != normal(&base);
                    drafts.change(task, |drafts| {
                        drafts.description = changed.then_some(DescriptionDraft { markup, base });
                    });
                }
            })
            .tie(editor.view());

        let news = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["detail-problem"])
            .visible(false)
            .build();
        let save = gtk::Button::builder()
            .label("Save")
            .css_classes(["suggested-action"])
            .tooltip_text("Ctrl+Enter")
            .build();
        save.set_widget_name("detail-description-save");
        let cancel = gtk::Button::builder().label(CANCEL).css_classes(["flat"]).build();
        cancel.set_widget_name("detail-description-cancel");
        editor
            .on_change({
                let cancel = cancel.downgrade();
                move || {
                    if let Some(cancel) = cancel.upgrade() {
                        cancel.set_label("Discard changes");
                    }
                }
            })
            .tie(editor.view());
        if resumed {
            cancel.set_label("Discard changes");
        }
        let bar = gtk::Box::builder().spacing(6).css_classes(["detail-composer-bar"]).build();
        let hint = KeyHint::new("<Control>Return");
        hint.widget().set_hexpand(true);
        hint.widget().set_halign(gtk::Align::End);
        bar.append(hint.widget());
        bar.append(&cancel);
        bar.append(&save);

        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["detail-composer", "description"])
            .build();
        root.append(&toolbar(&editor));
        root.append(editor.view());
        root.append(&bar);
        let weak = Rc::downgrade(self);
        save.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.save();
            }
        });
        let weak = Rc::downgrade(self);
        cancel.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.finish(task);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                && modifiers.contains(gdk::ModifierType::CONTROL_MASK)
                && let Some(this) = weak.upgrade()
                && !this.editing.borrow().as_ref().is_some_and(|e| e.editor.is_composing())
            {
                this.save();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        root.add_controller(keys);

        self.reader.set_visible(false);
        self.edit.set_visible(false);
        self.section.body().append(&news);
        self.section.body().append(&root);
        let editing = Editing { task, editor: editor.clone(), base, news, save, cancel };
        self.editing.replace(Some(editing.clone()));
        // Before the task was read there is nothing to compare with.
        if self.task.get().is_some() {
            self.compare(&editing);
        }
        if !resumed {
            editor.view().grab_focus();
        }
    }

    /// Wrike's text was read again while the editor is open.
    fn follow(self: &Rc<Self>, editing: &Editing) {
        let now = self.source.borrow().clone();
        if normal(&now) != normal(&editing.base.borrow()) && editing.is_untouched() {
            // Nothing was written, so there is nothing to choose between.
            if !Document::parse(&now).is_fully_editable() {
                self.finish(editing.task);
                return;
            }
            editing.editor.set_markup(&now);
            editing.base.replace(now);
            editing.cancel.set_label(CANCEL);
        }
        self.compare(editing);
    }

    /// Tells the user when Wrike's text is not the one they started from.
    fn compare(self: &Rc<Self>, editing: &Editing) {
        let now = self.source.borrow().clone();
        let news = &editing.news;
        if normal(&now) == normal(&editing.base.borrow()) {
            news.set_visible(false);
            return;
        }
        clear(news);
        let label = note(
            "The description was changed in Wrike while you were writing. Saving puts yours in \
             its place.",
        );
        label.remove_css_class("dimmed");
        news.append(&label);
        let buttons = gtk::Box::builder().spacing(6).build();
        let look = gtk::Button::with_label("Show theirs");
        look.connect_clicked(move |button| {
            let content = render::document(&Document::parse(&now), None);
            content.add_css_class("detail-editor");
            let scroller = gtk::ScrolledWindow::builder()
                .child(&content)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(360)
                .width_request(320)
                .build();
            let popover = gtk::Popover::builder().child(&scroller).has_arrow(false).build();
            pop_at(&popover, button, None);
        });
        let theirs = gtk::Button::with_label("Use theirs");
        let (weak, task) = (Rc::downgrade(self), editing.task);
        theirs.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.finish(task);
            }
        });
        buttons.append(&look);
        buttons.append(&theirs);
        news.append(&buttons);
        news.set_visible(true);
    }

    fn save(self: &Rc<Self>) {
        let Some(editing) = self.editing.borrow().clone() else { return };
        if !editing.save.is_sensitive() {
            return;
        }
        let markup = editing.editor.markup();
        if editing.is_untouched() || markup == normal(&self.source.borrow()) {
            self.finish(editing.task);
            return;
        }
        editing.save.set_sensitive(false);
        editing.editor.flush();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let edit = Edit::SetDescription(editing.task, markup.clone());
            let stored = this.cx.store("Description saved", edit).await;
            editing.save.set_sensitive(true);
            if !stored {
                return;
            }
            if this.task.get() == Some(editing.task) {
                this.source.replace(markup.clone());
                this.shown.set(markup.clone());
            }
            // Typing may have gone on; then the editor stays with what it has.
            if editing.editor.markup() == markup {
                this.finish(editing.task);
            } else {
                editing.base.replace(markup);
                editing.news.set_visible(false);
            }
        });
    }

    /// Closes the editor and forgets the draft.
    fn finish(self: &Rc<Self>, task: TaskId) {
        let here = self.editing.borrow().as_ref().is_some_and(|editing| editing.task == task);
        if here {
            self.close();
            self.show();
            self.edit.grab_focus();
        }
        self.cx.drafts.change(task, |drafts| drafts.description = None);
    }

    fn close(&self) {
        let Some(editing) = self.editing.take() else { return };
        let body = self.section.body();
        if let Some(root) = editing.editor.view().parent() {
            body.remove(&root);
        }
        body.remove(&editing.news);
        self.reader.set_visible(true);
    }
}

/// The button that closes the editor while nothing was written.
const CANCEL: &str = "Cancel";

fn find_ticks(root: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
    let mut child = root.first_child();
    while let Some(widget) = child {
        if widget.is::<gtk::CheckButton>() {
            found.push(widget.clone());
        } else {
            find_ticks(&widget, found);
        }
        child = widget.next_sibling();
    }
}

/// The same text always gives the same markup in this form, however it was written before.
fn normal(markup: &str) -> String {
    let document = Document::parse(markup);
    if document.blocks.is_empty() { String::new() } else { document.to_html() }
}

/// Buttons for what the keys and the shorthand do as well.
pub(crate) fn toolbar(editor: &Editor) -> gtk::Box {
    let bar = gtk::Box::builder().spacing(1).css_classes(["detail-toolbar"]).build();
    let shape = gtk::MenuButton::builder()
        .css_classes(["flat", "detail-shape"])
        .tooltip_text("Kind of line")
        .hexpand(true)
        .halign(gtk::Align::Start)
        .build();
    shape.set_widget_name("detail-shape");
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let popover = gtk::Popover::builder()
        .child(&list)
        .has_arrow(false)
        .halign(gtk::Align::Start)
        .css_classes(["picker", "detail-menu"])
        .build();
    for (kind, title, hint) in SHAPES {
        let line = gtk::Box::builder().spacing(18).build();
        line.append(&gtk::Label::builder().label(title).xalign(0.0).hexpand(true).build());
        line.append(&gtk::Label::builder().label(hint).css_classes(["dimmed", "caption"]).build());
        let button = gtk::Button::builder().child(&line).css_classes(["flat"]).build();
        describe::set_label(&button, title);
        button.connect_clicked({
            let (editor, popover) = (editor.clone(), popover.downgrade());
            move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                editor.set_shape(kind);
            }
        });
        list.append(&button);
    }
    shape.set_popover(Some(&popover));
    bar.append(&shape);

    let mut toggles = Vec::new();
    for (format, icon, label) in FORMATS {
        let toggle = gtk::ToggleButton::builder().tooltip_text(label).css_classes(["flat"]).build();
        // There is no usual icon for code.
        if icon.ends_with("symbolic") {
            toggle.set_icon_name(icon);
        } else {
            toggle.set_label(icon);
        }
        describe::set_label(&toggle, label);
        toggle.connect_clicked({
            let editor = editor.clone();
            move |_| editor.toggle(format)
        });
        bar.append(&toggle);
        toggles.push((format, toggle));
    }
    let link = icon_button("insert-link-symbolic", "Link");
    link.set_widget_name("detail-insert-link");
    link.connect_clicked({
        let editor = editor.clone();
        move |button| {
            let old = editor.link().unwrap_or_default();
            let editor = editor.clone();
            let hint = "An address, or empty for no link";
            let popover = ask_text("Address of the link", hint, &old, false, move |text| {
                editor.set_link(text)
            });
            pop_at(&popover, button, None);
        }
    });
    bar.append(&link);
    let mention = mention_button();
    mention.connect_clicked({
        let editor = editor.clone();
        move |_| editor.mention()
    });
    bar.append(&mention);

    let refresh = {
        let (editor, shape) = (editor.clone(), shape.downgrade());
        move || {
            let style = editor.style();
            for (format, toggle) in &toggles {
                toggle.set_active(format.is_on(&style));
            }
            if let Some(shape) = shape.upgrade() {
                let now = editor.shape();
                let title = SHAPES.iter().find(|(kind, ..)| Some(*kind) == now).map(|kind| kind.1);
                shape.set_label(title.unwrap_or("Heading"));
            }
        }
    };
    refresh();
    editor.on_move(refresh).tie(&bar);
    bar
}

const SHAPES: [(Shape, &str, &str); 9] = [
    (Shape::Text, "Text", ""),
    (Shape::Heading(1), "Heading 1", "# "),
    (Shape::Heading(2), "Heading 2", "## "),
    (Shape::Heading(3), "Heading 3", "### "),
    (Shape::Bullets, "Bullets", "- "),
    (Shape::Numbers, "Numbers", "1. "),
    (Shape::Checklist, "Checklist", "[] "),
    (Shape::Quote, "Quote", "> "),
    (Shape::Code, "Code", ""),
];

const FORMATS: [(Format, &str, &str); 5] = [
    (Format::Bold, "format-text-bold-symbolic", "Bold (Ctrl+B)"),
    (Format::Italic, "format-text-italic-symbolic", "Italic (Ctrl+I)"),
    (Format::Underline, "format-text-underline-symbolic", "Underline (Ctrl+U)"),
    (Format::Strike, "format-text-strikethrough-symbolic", "Strike through (Ctrl+Shift+X)"),
    (Format::Code, "</>", "Code"),
];
