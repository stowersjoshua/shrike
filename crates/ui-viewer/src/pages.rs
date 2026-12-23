//! What is shown while a file is on its way, and instead of one.

use gtk::prelude::*;
use model::{Attachment, DownloadProgress};
use ui_kit::{describe, empty_state, file_icon, format, progress_text, show_progress};

/// A page with one button, and that button.
pub(crate) struct Page {
    pub(crate) root: gtk::Widget,
    pub(crate) button: gtk::Button,
}

fn page(icon: &str, title: &str, text: &str, button: &str) -> Page {
    let page = empty_state(icon, title, text);
    page.set_widget_name("viewer-page");
    let button = gtk::Button::builder()
        .label(button)
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    button.set_widget_name("viewer-page-button");
    page.set_child(Some(&button));
    Page { root: page.upcast(), button }
}

/// For a file that another program can show. `why` says it if one expects to see it here.
pub(crate) fn elsewhere(file: &Attachment, why: Option<&str>) -> Page {
    let size = file.size.map(format::file_size);
    let text: Vec<_> = size.as_deref().into_iter().chain(why).collect();
    let page = page(file_icon(file), &file.name, &text.join("\n"), "Open");
    page.button.add_css_class("suggested-action");
    describe::set_label(&page.button, &format!("Open {}", file.name));
    page
}

pub(crate) fn trouble(title: &str, text: &str) -> Page {
    page("dialog-error-symbolic", title, text, "Try again")
}

pub(crate) fn canceled(file: &Attachment) -> Page {
    page(file_icon(file), &file.name, "The download was canceled.", "Download")
}

/// How far a download is, with a way to give it up.
#[derive(Debug)]
pub(crate) struct Progress {
    pub(crate) root: gtk::Widget,
    pub(crate) cancel: gtk::Button,
    bar: gtk::ProgressBar,
    text: gtk::Label,
}

impl Progress {
    pub(crate) fn new(file: &Attachment) -> Self {
        let title = gtk::Label::builder()
            .label("Getting the file")
            .css_classes(["heading"])
            .wrap(true)
            .build();
        let bar = gtk::ProgressBar::builder().halign(gtk::Align::Center).build();
        describe::set_label(&bar, &format!("Download of {}", file.name));
        let text = gtk::Label::builder().css_classes(["dimmed", "numeric"]).wrap(true).build();
        text.set_widget_name("viewer-progress");
        let cancel = gtk::Button::builder()
            .label("Cancel")
            .halign(gtk::Align::Center)
            .css_classes(["pill"])
            .build();
        cancel.set_widget_name("viewer-cancel");
        describe::set_label(&cancel, "Cancel the download");
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["viewer-progress"])
            .build();
        root.append(&title);
        root.append(&bar);
        root.append(&text);
        root.append(&cancel);
        cancel.set_margin_top(12);
        Self { root: root.upcast(), cancel, bar, text }
    }

    pub(crate) fn set(&self, progress: Option<DownloadProgress>) {
        show_progress(&self.bar, progress);
        self.text.set_text(&progress_text(progress));
    }
}

/// The file is here and takes a moment to be read.
pub(crate) fn reading() -> gtk::Widget {
    let spinner = adw::Spinner::builder()
        .width_request(32)
        .height_request(32)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    describe::set_label(&spinner, "Opening the file");
    spinner.upcast()
}
