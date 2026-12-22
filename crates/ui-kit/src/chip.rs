//! The rounded buttons of the filter bar.

use gtk::prelude::*;

use crate::describe;

/// "Status **is not completed** ✕": a label, a value in bold, and optionally a close button.
#[derive(Clone, Debug)]
pub struct Chip {
    root: gtk::Box,
    label: gtk::Label,
    value: gtk::Label,
    button: gtk::Button,
    close: gtk::Button,
}

impl Chip {
    pub fn new(label: &str, value: &str) -> Self {
        let text = gtk::Label::new(None);
        let bold = gtk::Label::builder()
            .css_classes(["value"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(28)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        content.append(&text);
        content.append(&bold);
        let button = gtk::Button::builder().child(&content).css_classes(["flat"]).build();
        let close = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .css_classes(["flat", "close"])
            .visible(false)
            .build();
        let root = gtk::Box::builder().css_classes(["chip"]).valign(gtk::Align::Center).build();
        root.append(&button);
        root.append(&close);
        let this = Self { root, label: text, value: bold, button, close };
        this.set(label, value);
        this
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    pub fn set(&self, label: &str, value: &str) {
        self.label.set_text(label);
        self.label.set_visible(!label.is_empty());
        self.value.set_text(value);
        self.value.set_visible(!value.is_empty());
        describe::set_label(&self.button, format!("{label} {value}").trim());
        describe::set_label(&self.close, format!("Remove {label} {value}").trim());
    }

    /// Called with the chip's widget, to attach a popover to.
    pub fn on_click(self, f: impl Fn(&gtk::Widget) + 'static) -> Self {
        let root = self.root.downgrade();
        self.button.connect_clicked(move |_| {
            if let Some(root) = root.upgrade() {
                f(root.upcast_ref());
            }
        });
        self
    }

    /// Puts an icon before the label.
    pub fn icon(self, name: &str) -> Self {
        if let Some(content) = self.label.parent().and_downcast::<gtk::Box>() {
            content.prepend(&gtk::Image::from_icon_name(name));
        }
        self
    }

    /// Adds a close button.
    pub fn on_remove(self, f: impl Fn() + 'static) -> Self {
        self.close.set_visible(true);
        self.root.add_css_class("closable");
        self.close.connect_clicked(move |_| f());
        self
    }
}

/// A chip that does something: "Today".
pub fn chip_button(label: &str) -> gtk::Button {
    gtk::Button::builder().label(label).css_classes(["chip"]).valign(gtk::Align::Center).build()
}

/// Chips next to each other, on another line if they do not fit.
pub fn chip_row() -> adw::WrapBox {
    adw::WrapBox::builder().child_spacing(6).line_spacing(6).build()
}

/// A chip that opens a popover: "Weeks ▾".
pub fn chip_menu(label: &str, popover: &impl IsA<gtk::Popover>) -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .label(label)
        .popover(popover)
        .css_classes(["chip"])
        .valign(gtk::Align::Center)
        .build()
}

/// A chip that is on or off, and says which: "Critical path **on**".
pub fn chip_toggle(label: &str, active: bool) -> gtk::ToggleButton {
    let state = gtk::Label::builder().css_classes(["value"]).build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    content.append(&gtk::Label::new(Some(label)));
    content.append(&state);
    let button = gtk::ToggleButton::builder()
        .child(&content)
        .active(active)
        .css_classes(["chip"])
        .valign(gtk::Align::Center)
        .build();
    describe::set_label(&button, label);
    button
        .bind_property("active", &state, "label")
        .transform_to(|_, active: bool| Some(if active { "on" } else { "off" }.to_owned()))
        .sync_create()
        .build();
    button
}
