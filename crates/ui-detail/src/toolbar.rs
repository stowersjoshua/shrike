//! The buttons above an editor.

use gtk::prelude::*;
use ui_kit::{describe, icon_button, pop_at};

use crate::composer::mention_button;
use crate::editor::{Editor, Format, Shape};
use crate::parts::ask_text;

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
