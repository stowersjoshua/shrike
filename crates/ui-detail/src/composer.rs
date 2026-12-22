//! The field for a comment, with everything around it.

use std::cell::Cell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ui_kit::{KeyHint, LiveData, Subscription, describe};

use crate::editor::Editor;
use crate::parts::Trouble;

/// The longest comment that Wrike takes, in characters.
const LIMIT: usize = 20_000;

/// Sends the markup, and answers whether it was stored.
type Send = Rc<dyn Fn(String) -> Pin<Box<dyn Future<Output = bool>>>>;

/// What the field is for.
pub(crate) struct Purpose {
    pub placeholder: &'static str,
    pub button: &'static str,
    pub id: &'static str,
    /// Whether it can be closed again.
    pub closes: bool,
}

#[derive(Clone)]
pub(crate) struct Composer(Rc<Inner>);

struct Inner {
    root: gtk::Box,
    editor: Editor,
    placeholder: gtk::Label,
    bar: gtk::Box,
    start: gtk::Box,
    send_button: gtk::Button,
    cancel: gtk::Button,
    trouble: Trouble,
    closes: bool,
    sending: Cell<bool>,
    send: Send,
}

impl Composer {
    pub(crate) fn new<F: Future<Output = bool> + 'static>(
        data: &LiveData,
        purpose: Purpose,
        send: impl Fn(String) -> F + 'static,
    ) -> Self {
        let Purpose { placeholder, button, id, closes } = purpose;
        let editor = Editor::new(data, placeholder, id, false);
        let placeholder = gtk::Label::builder()
            .label(placeholder)
            .xalign(0.0)
            .valign(gtk::Align::Start)
            .can_target(false)
            .css_classes(["dimmed", "detail-placeholder"])
            .build();
        let field = gtk::Overlay::builder().child(editor.view()).build();
        field.add_overlay(&placeholder);
        let mention = mention_button();
        mention.connect_clicked({
            let editor = editor.clone();
            move |_| editor.mention()
        });
        let start = gtk::Box::builder().hexpand(true).build();
        start.append(&mention);
        let cancel = gtk::Button::builder().label("Cancel").css_classes(["flat"]).build();
        cancel.set_visible(closes);
        let send_button = gtk::Button::builder()
            .label(button)
            .css_classes(["suggested-action"])
            .tooltip_text("Ctrl+Enter")
            .build();
        send_button.set_widget_name(&format!("{id}-send"));
        let bar = gtk::Box::builder().spacing(6).css_classes(["detail-composer-bar"]).build();
        bar.append(&start);
        bar.append(KeyHint::new("<Control>Return").widget());
        bar.append(&cancel);
        bar.append(&send_button);
        let trouble = Trouble::new();
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["detail-composer"])
            .build();
        root.append(&field);
        root.append(trouble.widget());
        root.append(&bar);
        let this = Self(Rc::new(Inner {
            root,
            editor,
            placeholder,
            bar,
            start,
            send_button,
            cancel,
            trouble,
            closes,
            sending: Cell::new(false),
            send: Rc::new(move |markup| Box::pin(send(markup))),
        }));
        this.connect();
        this.0.refresh();
        this
    }

    fn connect(&self) {
        let this = &self.0;
        let weak = Rc::downgrade(this);
        this.editor
            .on_change(move || {
                if let Some(this) = weak.upgrade() {
                    this.refresh();
                }
            })
            .tie(&this.root);
        let weak = Rc::downgrade(this);
        this.send_button.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.send();
            }
        });
        let weak = Rc::downgrade(this);
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            let Some(this) = weak.upgrade().filter(|this| !this.editor.is_composing()) else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter
                    if modifiers.contains(gdk::ModifierType::CONTROL_MASK) =>
                {
                    this.send();
                    glib::Propagation::Stop
                }
                gdk::Key::Escape if this.closes && this.editor.is_empty() => {
                    this.cancel.emit_clicked();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        this.root.add_controller(keys);
        // The buttons are in the way only while somebody writes.
        let weak = Rc::downgrade(this);
        let focus = gtk::EventControllerFocus::new();
        focus.connect_contains_focus_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
        });
        focus.connect_enter({
            let weak = Rc::downgrade(this);
            move |_| {
                if let Some(this) = weak.upgrade() {
                    this.bar.set_visible(true);
                }
            }
        });
        this.root.add_controller(focus);
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    pub(crate) fn editor(&self) -> &Editor {
        &self.0.editor
    }

    /// Adds a button at the start of the bar.
    pub(crate) fn add_button(&self, button: &gtk::Button) {
        self.0.start.append(button);
    }

    pub(crate) fn on_cancel(&self, f: impl Fn() + 'static) {
        self.0.cancel.connect_clicked(move |_| f());
    }

    /// The user paused after writing. Gets the markup, for a draft.
    pub(crate) fn on_pause(&self, f: impl Fn(String) + 'static) -> Subscription {
        let weak = Rc::downgrade(&self.0);
        self.0.editor.on_pause(move || {
            if let Some(this) = weak.upgrade() {
                f(this.editor.markup());
            }
        })
    }

    pub(crate) fn focus(&self) {
        self.0.editor.view().grab_focus();
    }

    /// Something else will be written here. What was written must be safe by now.
    pub(crate) fn clear(&self) {
        // Even an empty field remembers what Ctrl+Z would bring back.
        self.0.editor.set_markup("");
    }

    pub(crate) fn set_markup(&self, markup: &str) {
        if self.0.editor.markup() != markup {
            self.0.editor.set_markup(markup);
        }
    }
}

impl Inner {
    fn refresh(&self) {
        let empty = self.editor.is_empty();
        self.placeholder.set_visible(self.editor.length() == 0);
        let busy = self.closes || !empty || self.root.focus_child().is_some();
        self.bar.set_visible(busy);
        self.cancel.set_label(if empty { "Cancel" } else { "Discard" });
        let length = self.editor.length();
        let too_long = length > LIMIT;
        self.trouble.set(
            too_long
                .then(|| format!("{} characters too long for Wrike", length - LIMIT))
                .as_deref(),
        );
        self.send_button.set_sensitive(!empty && !too_long && !self.sending.get());
        describe::set_label(&self.send_button, &self.send_button.label().unwrap_or_default());
    }

    fn send(self: &Rc<Self>) {
        if !self.send_button.is_sensitive() {
            return;
        }
        // The draft is what is sent, so that it is gone when this is stored, and still there if not.
        self.editor.flush();
        let markup = self.editor.markup();
        self.sending.set(true);
        self.refresh();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let stored = (this.send)(markup.clone()).await;
            this.sending.set(false);
            // Only what was stored goes. Typing may have gone on meanwhile, and after an error
            // the text stays.
            if stored && this.editor.markup() == markup {
                this.editor.set_markup("");
            }
            this.refresh();
        });
    }
}

/// Opens the list of people, for those who do not know that typing @ does the same.
pub(crate) fn mention_button() -> gtk::Button {
    let button = gtk::Button::builder()
        .label("@")
        .tooltip_text("Mention somebody (@)")
        .css_classes(["flat", "detail-mention"])
        .build();
    describe::set_label(&button, "Mention somebody");
    button
}
