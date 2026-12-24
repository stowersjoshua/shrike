//! Small widgets that the sections of the pane are made of.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, pango};
use ui_kit::{Preedit, describe, icon_button, pop_at};

/// Remembers what is shown, so that a refresh without news touches no widget.
#[derive(Debug)]
pub(crate) struct Shown<T>(RefCell<Option<T>>);

impl<T: PartialEq> Shown<T> {
    pub(crate) fn new() -> Self {
        Self(RefCell::new(None))
    }

    /// Whether this is something else than last time.
    pub(crate) fn set(&self, value: T) -> bool {
        let news = self.0.borrow().as_ref() != Some(&value);
        if news {
            self.0.replace(Some(value));
        }
        news
    }

    pub(crate) fn forget(&self) {
        self.0.replace(None);
    }
}

/// One property: its name, and a value that opens an editor.
#[derive(Clone, Debug)]
pub(crate) struct Prop {
    root: gtk::Box,
    name: gtk::Label,
    /// The value, a button unless the property is made of several parts.
    value: gtk::Widget,
    problems: gtk::Box,
}

impl Prop {
    /// The whole value is one button.
    pub(crate) fn button(name: &str, id: &str) -> Self {
        let button = gtk::Button::builder().css_classes(["flat", "detail-value"]).build();
        Self::new(name, id, button.upcast())
    }

    /// The value consists of widgets of its own, such as one chip per folder.
    pub(crate) fn parts(name: &str, id: &str) -> Self {
        let parts = adw::WrapBox::builder()
            .child_spacing(4)
            .line_spacing(4)
            .css_classes(["detail-parts"])
            .build();
        Self::new(name, id, parts.upcast())
    }

    fn new(name: &str, id: &str, value: gtk::Widget) -> Self {
        let label = gtk::Label::builder()
            .label(name)
            .xalign(0.0)
            .valign(gtk::Align::Start)
            // In characters, so that the column grows with the text size.
            .width_chars(13)
            .max_width_chars(13)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["detail-name"])
            .build();
        value.set_hexpand(true);
        value.set_widget_name(id);
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        line.append(&label);
        line.append(&value);
        let problems = gtk::Box::new(gtk::Orientation::Vertical, 6);
        problems.set_visible(false);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&line);
        root.append(&problems);
        Self { root, name: label, value, problems }
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// Where a conflict or a refusal of this property is explained.
    pub(crate) fn problems(&self) -> &gtk::Box {
        &self.problems
    }

    /// The button to attach a popover to, or the box of the parts.
    pub(crate) fn value(&self) -> &gtk::Widget {
        &self.value
    }

    pub(crate) fn set_name(&self, name: &str) {
        self.name.set_text(name);
        // The column is narrow; the full name is a hover away.
        self.name.set_tooltip_text((name.chars().count() > 13).then_some(name));
    }

    pub(crate) fn on_click(&self, f: impl Fn(&gtk::Widget) + 'static) {
        if let Some(button) = self.value.downcast_ref::<gtk::Button>() {
            button.connect_clicked(move |button| f(button.upcast_ref()));
        }
    }

    /// Shows the value. `text` is what a screen reader says after the name.
    pub(crate) fn show(&self, content: &impl IsA<gtk::Widget>, text: &str) {
        if let Some(button) = self.value.downcast_ref::<gtk::Button>() {
            content.set_halign(gtk::Align::Start);
            button.set_child(Some(content));
            describe::set_label(button, &format!("{}: {text}", self.name.text()));
        }
    }

    pub(crate) fn show_text(&self, text: &str, dim: bool) {
        self.show(&value_label(text, dim), text);
    }

    pub(crate) fn show_parts(&self, parts: &[gtk::Widget]) {
        if let Some(root) = self.value.downcast_ref::<adw::WrapBox>() {
            while let Some(old) = root.first_child() {
                root.remove(&old);
            }
            for part in parts {
                root.append(part);
            }
        }
    }

    /// A value that cannot be edited here still can be read and copied, but is not a button.
    pub(crate) fn set_editable(&self, editable: bool) {
        if editable {
            self.value.remove_css_class("fixed");
        } else {
            self.value.add_css_class("fixed");
        }
    }
}

pub(crate) fn value_label(text: &str, dim: bool) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        // Not wider than the pane because of one long word.
        .width_chars(1)
        .natural_wrap_mode(gtk::NaturalWrapMode::None)
        .build();
    if dim {
        label.add_css_class("dimmed");
    }
    label
}

/// A line of text on its own.
pub(crate) fn note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["dimmed", "caption"])
        .build()
}

/// A line that says what went wrong, hidden while nothing did.
#[derive(Clone, Debug)]
pub(crate) struct Trouble(gtk::Label);

impl Trouble {
    pub(crate) fn new() -> Self {
        let label = note("");
        label.remove_css_class("dimmed");
        label.add_css_class("error");
        label.set_visible(false);
        Self(label)
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.upcast_ref()
    }

    pub(crate) fn set(&self, text: Option<&str>) {
        let text = text.unwrap_or_default();
        if self.0.text() != text {
            self.0.set_text(text);
            ui_kit::announce(&self.0, text);
        }
        self.0.set_visible(!text.is_empty());
    }
}

/// A heading with buttons at its end, and what belongs to it.
#[derive(Clone, Debug)]
pub(crate) struct Section {
    root: gtk::Box,
    count: gtk::Label,
    line: gtk::Box,
    body: gtk::Box,
    problems: gtk::Box,
}

impl Section {
    pub(crate) fn new(title: &str, id: &str) -> Self {
        let heading = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .css_classes(["heading"])
            .accessible_role(gtk::AccessibleRole::Heading)
            .build();
        let count = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["dimmed", "caption"])
            .build();
        let line = gtk::Box::builder().spacing(6).css_classes(["detail-heading"]).build();
        line.append(&heading);
        line.append(&count);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let problems = gtk::Box::new(gtk::Orientation::Vertical, 6);
        problems.set_visible(false);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["detail-section"])
            .build();
        root.set_widget_name(id);
        root.append(&line);
        root.append(&body);
        root.append(&problems);
        Self { root, count, line, body, problems }
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub(crate) fn body(&self) -> &gtk::Box {
        &self.body
    }

    pub(crate) fn problems(&self) -> &gtk::Box {
        &self.problems
    }

    /// Dimmed text next to the title, such as "2 of 5".
    pub(crate) fn set_count(&self, text: &str) {
        self.count.set_text(text);
    }

    /// Adds a button at the end of the heading.
    pub(crate) fn action(&self, icon: &str, label: &str, id: &str) -> gtk::Button {
        let button = icon_button(icon, label);
        button.add_css_class("detail-action");
        button.set_widget_name(id);
        self.line.append(&button);
        button
    }
}

/// Makes `parent` have exactly these children in this order. Widgets that stay are not taken out,
/// so they keep the focus and whatever is typed in them.
pub(crate) fn arrange(parent: &gtk::Box, wanted: &[gtk::Widget]) {
    let mut child = parent.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if !wanted.contains(&widget) {
            parent.remove(&widget);
        }
    }
    let mut before: Option<gtk::Widget> = None;
    for widget in wanted {
        if widget.parent().is_none() {
            parent.insert_child_after(widget, before.as_ref());
        } else if widget.prev_sibling() != before {
            parent.reorder_child_after(widget, before.as_ref());
        }
        before = Some(widget.clone());
    }
}

pub(crate) fn clear(parent: &gtk::Box) {
    arrange(parent, &[]);
}

/// Asks for one line of text next to a value. `apply` gets what was typed and may refuse it with
/// an explanation, which is shown below the field.
///
/// Enter and a click elsewhere apply it, Escape does not.
pub(crate) fn ask_text(
    label: &str,
    hint: &str,
    value: &str,
    lines: bool,
    apply: impl Fn(&str) -> Result<(), String> + 'static,
) -> gtk::Popover {
    let trouble = Trouble::new();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["detail-editor"])
        .build();
    let field: gtk::Widget;
    let read: Rc<dyn Fn() -> String>;
    if lines {
        let view = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .css_classes(["detail-field"])
            .build();
        view.buffer().set_text(value);
        describe::set_label(&view, label);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(220)
            .build();
        content.append(&scroller);
        let buffer = view.buffer();
        read = Rc::new(move || all_text(&buffer));
        field = view.upcast();
    } else {
        let entry = gtk::Entry::builder().text(value).placeholder_text(hint).build();
        describe::set_label(&entry, label);
        content.append(&entry);
        read = Rc::new({
            let entry = entry.downgrade();
            move || entry.upgrade().map(|entry| entry.text().into()).unwrap_or_default()
        });
        field = entry.upcast();
    }
    if !hint.is_empty() {
        content.append(&note(hint));
    }
    content.append(trouble.widget());
    let popover = gtk::Popover::builder()
        .child(&content)
        .has_arrow(false)
        .css_classes(["picker"])
        .width_request(260)
        .build();

    let before = value.to_owned();
    // Nothing is left to apply after it was applied or given up.
    let done = Rc::new(Cell::new(false));
    let apply = Rc::new({
        let done = done.clone();
        move || -> bool {
            if done.get() {
                return true;
            }
            let text = read();
            let result = if text == before { Ok(()) } else { apply(&text) };
            trouble.set(result.as_ref().err().map(String::as_str));
            done.set(result.is_ok());
            result.is_ok()
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (apply, done) = (apply.clone(), done.clone());
        let (popover, preedit) = (popover.downgrade(), Preedit::of(&field));
        move |_, key, _, modifiers| {
            if preedit.is_active() {
                return glib::Propagation::Proceed;
            }
            let close = match key {
                gdk::Key::Escape => {
                    done.set(true);
                    true
                }
                gdk::Key::Return | gdk::Key::KP_Enter
                    if !modifiers.contains(gdk::ModifierType::SHIFT_MASK) =>
                {
                    if !apply() {
                        return glib::Propagation::Stop;
                    }
                    true
                }
                _ => return glib::Propagation::Proceed,
            };
            if close && let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            glib::Propagation::Stop
        }
    });
    field.add_controller(keys);
    popover.connect_show(move |_| {
        field.grab_focus();
    });
    popover.connect_closed(move |popover| {
        // A click elsewhere means "done".
        if !apply() {
            come_back(popover);
        }
    });
    popover
}

/// Opens an editor again that was closed by a click elsewhere while its text was refused. The text
/// is not thrown away: the explanation is there, and Escape gives it up.
pub(crate) fn come_back(popover: &gtk::Popover) {
    let Some(parent) = popover.parent() else { return };
    let handler = Rc::new(Cell::new(None));
    let own = handler.clone();
    // It is taken off its parent when it has closed, however long that takes on a busy computer.
    handler.set(Some(popover.connect_parent_notify(move |popover| {
        if popover.parent().is_some() {
            return;
        }
        if let Some(own) = own.take() {
            popover.disconnect(own);
        }
        let (popover, parent) = (popover.clone(), parent.clone());
        glib::idle_add_local_once(move || {
            if parent.is_mapped() && popover.parent().is_none() {
                pop_at(&popover, &parent, None);
            }
        });
    })));
}

pub(crate) fn all_text(buffer: &gtk::TextBuffer) -> String {
    let (start, end) = buffer.bounds();
    buffer.text(&start, &end, true).into()
}

/// A button that reads like text, for the title of another task.
pub(crate) fn link_button(text: &str) -> gtk::Button {
    let label =
        gtk::Label::builder().label(text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
    let button = gtk::Button::builder()
        .child(&label)
        .hexpand(true)
        .css_classes(["flat", "detail-link"])
        .build();
    button.set_tooltip_text((text.chars().count() > 32).then_some(text));
    describe::set_label(&button, text);
    button
}
