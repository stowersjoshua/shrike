//! Edits that Wrike refused or that conflict, explained next to what they changed.

use std::collections::HashSet;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use markup::Document;
use model::{AttentionItem, Edit, EditId, FieldId, Problem, Resolution, TaskDetail};
use ui_kit::{LiveData, Saving};

use crate::cx::Cx;
use crate::parts::{Shown, Trouble, arrange, value_label};

/// The part of the pane that an edit belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    Title,
    Status,
    Importance,
    Dates,
    Assignees,
    Folders,
    Parents,
    Field(FieldId),
    Description,
    Links,
    Comments,
    Attachments,
    /// The task as a whole.
    Top,
}

pub(crate) struct Problems {
    cx: Rc<Cx>,
    shown: Shown<Vec<AttentionItem>>,
}

impl Problems {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        Self { cx: cx.clone(), shown: Shown::new() }
    }

    /// Another task is shown, whose boxes are empty.
    pub(crate) fn forget(&self) {
        self.shown.forget();
    }

    /// Fills the box of each place. `places` lists every place with its box, `Top` included.
    pub(crate) fn show(
        &self,
        detail: &TaskDetail,
        items: Vec<AttentionItem>,
        places: &[(Place, gtk::Box)],
    ) {
        let items: Vec<_> = items.into_iter().filter(|item| concerns(item, detail)).collect();
        let boxes: HashSet<_> = places.iter().map(|(place, _)| *place).collect();
        if !self.shown.set(items.clone()) {
            return;
        }
        let place = |item: &AttentionItem| {
            let place = place_of(&item.edit);
            if boxes.contains(&place) { place } else { Place::Top }
        };
        for (at, root) in places {
            let cards: Vec<_> = items
                .iter()
                .filter(|item| place(item) == *at)
                .map(|item| problem_card(self.cx.data(), item))
                .collect();
            arrange(root, &cards);
            root.set_visible(!cards.is_empty());
        }
    }
}

/// What went wrong with an edit, with both texts of a conflict and the ways to decide. The pane
/// and the list of all pending edits show the same.
pub fn problem_card(data: &LiveData, item: &AttentionItem) -> gtk::Widget {
    crate::style();
    let written = written(&item.edit);
    let (title, lines, mine, discard) = match &item.problem {
        Problem::Conflict { mine, theirs } => {
            let show = |text: &str| match item.edit {
                Edit::SetDescription(..) | Edit::ChangeComment { .. } => readable(text),
                _ => text.to_owned(),
            };
            let lines = vec![
                format!("Yours: {}", or_nothing(&show(mine))),
                format!("In Wrike: {}", or_nothing(&show(theirs))),
            ];
            ("Also changed in Wrike", lines, Some("Keep mine"), "Use theirs")
        }
        Problem::Rejected { message } => {
            let mut lines = vec![message.clone()];
            lines.extend(written.map(|text| format!("You wrote: {text}")));
            (refused(&item.edit), lines, Some("Try again"), "Discard")
        }
        Problem::TaskGone => {
            let mut lines = vec!["The task was deleted in Wrike.".to_owned()];
            lines.extend(written.map(|text| format!("You wrote: {text}")));
            ("Not saved in Wrike", lines, None, "Discard my edit")
        }
        Problem::FolderGone { title } => {
            let mut lines = vec![without_folder(&item.edit, title)];
            lines.extend(written.map(|text| format!("You wrote: {text}")));
            ("Not saved in Wrike", lines, None, "Discard my edit")
        }
        Problem::MaybeSent => {
            let (title, risk, again, not) = doubt(&item.edit);
            let mut lines: Vec<_> = written.map(|text| format!("“{text}”")).into_iter().collect();
            lines.push(risk.to_owned());
            (title, lines, Some(again), not)
        }
    };
    let card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["detail-problem"])
        .build();
    card.set_widget_name("detail-problem");
    let head = gtk::Box::builder().spacing(7).build();
    head.append(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
    let title = value_label(title, false);
    title.add_css_class("heading");
    title.set_hexpand(true);
    head.append(&title);
    card.append(&head);
    let mut long = Vec::new();
    for line in lines {
        let label = value_label(&line, false);
        if is_long(&line) {
            shorten(&label, true);
            long.push(label.clone());
        }
        card.append(&label);
    }
    let trouble = Trouble::new();
    card.append(trouble.widget());
    // Too narrow a window puts them below each other.
    let buttons = adw::WrapBox::builder()
        .child_spacing(6)
        .line_spacing(6)
        .css_classes(["detail-problem-choices"])
        .build();
    for (label, how) in [(mine, Resolution::UseMine), (Some(discard), Resolution::Discard)] {
        let Some(label) = label else { continue };
        buttons.append(&choice(data, label, item.id, how, &buttons, &trouble));
    }
    if !long.is_empty() {
        buttons.append(&whole_text(long));
    }
    card.append(&buttons);
    card.upcast()
}

/// Nobody should have to decide between two texts of which only the beginning is on screen.
fn whole_text(labels: Vec<gtk::Label>) -> gtk::ToggleButton {
    let button = gtk::ToggleButton::builder().label("Show all of it").css_classes(["flat"]).build();
    button.connect_toggled(move |button| {
        for label in &labels {
            shorten(label, !button.is_active());
        }
    });
    button
}

const LINES: i32 = 6;

fn is_long(text: &str) -> bool {
    text.chars().count() > 240 || text.lines().count() > 6
}

fn shorten(label: &gtk::Label, on: bool) {
    label.set_lines(if on { LINES } else { -1 });
    label.set_ellipsize(match on {
        true => gtk::pango::EllipsizeMode::End,
        false => gtk::pango::EllipsizeMode::None,
    });
    label.set_selectable(!on);
}

/// Something was sent, and nobody knows whether it arrived. The title, what could go wrong, and
/// the names of both ways.
fn doubt(edit: &Edit) -> (&'static str, &'static str, &'static str, &'static str) {
    match edit {
        Edit::CreateTask(_) => (
            "This task may have been created already",
            "Look for it in Wrike first. Creating it again could make a second one.",
            "Create again",
            "Do not create",
        ),
        Edit::AddAttachment { .. } => (
            "This file may have been uploaded already",
            "Look for it in Wrike first. Uploading it again could make a second one.",
            "Upload again",
            "Do not upload",
        ),
        Edit::CreateFolder(_) => (
            "This folder may have been created already",
            "Look for it in Wrike first. Creating it again could make a second one.",
            "Create again",
            "Do not create",
        ),
        Edit::AddComment { .. } | Edit::ChangeComment { .. } => (
            "This comment may have been sent already",
            "Sending it again could notify people twice.",
            "Send again",
            "Do not send",
        ),
        // What sets a value or moves something has the same result the second time.
        _ => (
            "This edit may have been saved already",
            "It is safe to send it again.",
            "Send again",
            "Do not send",
        ),
    }
}

/// The title of an edit that Wrike said no to. The reason that it gave comes below. A link can also
/// wait for the user before anything was sent.
fn refused(edit: &Edit) -> &'static str {
    match edit {
        Edit::CreateFolder(_) => "Wrike did not create this folder",
        Edit::RenameFolder(..) => "Wrike did not rename this folder",
        Edit::DeleteFolder(_) => "Wrike did not delete this folder",
        Edit::RestoreFolder(_) => "Wrike did not bring this folder back",
        Edit::AddLink { .. } => "This link was not made",
        _ => "Wrike refused this edit",
    }
}

/// What an edit wanted with a folder that somebody deleted in Wrike.
fn without_folder(edit: &Edit, title: &str) -> String {
    // It can have been gone before it was ever known here.
    let folder = if title.is_empty() { "The folder".to_owned() } else { format!("“{title}”") };
    let what = match edit {
        Edit::CreateTask(_) => "where this task should go",
        Edit::AddFolder(..) => "where you moved this task",
        Edit::RemoveFolder(..) => "which you took this task out of",
        Edit::CreateFolder(_) => "where this folder should go",
        Edit::RestoreFolder(_) => "where this folder was",
        Edit::RenameFolder(..) => "which you renamed",
        Edit::DeleteFolder(_) => return format!("{folder} was already deleted in Wrike."),
        _ => return format!("{folder} was deleted in Wrike."),
    };
    format!("{folder}, {what}, was deleted in Wrike.")
}

fn choice(
    data: &LiveData,
    label: &str,
    edit: EditId,
    how: Resolution,
    buttons: &adw::WrapBox,
    trouble: &Trouble,
) -> gtk::Button {
    let button = gtk::Button::with_label(label);
    let (data, buttons, trouble) = (data.clone(), buttons.downgrade(), trouble.clone());
    button.connect_clicked(move |_| {
        let Some(buttons) = buttons.upgrade() else { return };
        // One answer only. The card goes away when the backend reports the new state.
        buttons.set_sensitive(false);
        let (reply, trouble) = (data.backend().resolve(edit, how), trouble.clone());
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            if let Err(error) = reply.await {
                trouble.set(Some(&format!("That did not work: {error}")));
                buttons.set_sensitive(true);
            }
            saving.done();
        });
    });
    button
}

fn concerns(item: &AttentionItem, detail: &TaskDetail) -> bool {
    let task = detail.task.id;
    match &item.edit {
        Edit::AddLink { predecessor, successor, .. } => [*predecessor, *successor].contains(&task),
        Edit::ChangeLink { link, .. } | Edit::RemoveLink(link) => {
            item.task == Some(task) || detail.links.iter().any(|(known, _)| known.id == *link)
        }
        _ => item.task == Some(task),
    }
}

fn place_of(edit: &Edit) -> Place {
    match edit {
        Edit::SetTitle(..) => Place::Title,
        Edit::SetStatus(..) => Place::Status,
        Edit::SetImportance(..) => Place::Importance,
        Edit::SetSchedule(..) => Place::Dates,
        Edit::SetField(_, field, _) => Place::Field(*field),
        Edit::SetDescription(..) => Place::Description,
        Edit::AddAssignee(..) | Edit::RemoveAssignee(..) => Place::Assignees,
        Edit::AddFolder(..) | Edit::RemoveFolder(..) => Place::Folders,
        Edit::AddParent(..) | Edit::RemoveParent(..) => Place::Parents,
        Edit::AddLink { .. } | Edit::ChangeLink { .. } | Edit::RemoveLink(_) => Place::Links,
        Edit::AddComment { .. } | Edit::ChangeComment { .. } | Edit::DeleteComment(_) => {
            Place::Comments
        }
        Edit::AddAttachment { .. } => Place::Attachments,
        Edit::CreateTask(_)
        | Edit::DeleteTask(_)
        | Edit::RestoreTask(_)
        | Edit::MoveNextTo { .. }
        | Edit::CreateFolder(_)
        | Edit::RenameFolder(..)
        | Edit::DeleteFolder(_)
        | Edit::RestoreFolder(_) => Place::Top,
    }
}

/// The text of an edit that would be lost with it.
fn written(edit: &Edit) -> Option<String> {
    let text = match edit {
        Edit::SetTitle(_, title) => title.clone(),
        Edit::SetDescription(_, markup)
        | Edit::AddComment { markup, .. }
        | Edit::ChangeComment { markup, .. } => readable(markup),
        Edit::CreateTask(task) => task.title.clone(),
        Edit::CreateFolder(folder) => folder.title.clone(),
        Edit::RenameFolder(_, title) => title.clone(),
        Edit::AddAttachment { path, .. } => path.file_name()?.to_string_lossy().into_owned(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn readable(markup: &str) -> String {
    Document::parse(markup).plain_text().trim().to_owned()
}

fn or_nothing(text: &str) -> &str {
    if text.trim().is_empty() { "nothing" } else { text }
}
