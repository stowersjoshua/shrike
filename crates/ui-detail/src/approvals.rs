//! Approvals, for reading. Wrike lets no other program decide them.

use std::rc::Rc;

use gtk::prelude::*;
use model::{Approval, ApprovalStatus, Contact, TaskDetail};
use ui_kit::{Avatars, format};

use crate::cx::Cx;
use crate::parts::{Section, Shown, clear, note, value_label};
use crate::properties::contact;

pub(crate) struct Approvals {
    cx: Rc<Cx>,
    section: Section,
    list: gtk::Box,
    shown: Shown<(Vec<Approval>, Vec<Contact>)>,
}

impl Approvals {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let section = Section::new("Approvals", "detail-approvals");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 8);
        let review = gtk::Button::builder()
            .label("Review in Wrike")
            .action_name("win.open-in-wrike")
            .halign(gtk::Align::Start)
            .tooltip_text("Wrike does not let other programs approve or reject")
            .css_classes(["detail-more"])
            .build();
        section.body().append(&list);
        section.body().append(&review);
        Self { cx: cx.clone(), section, list, shown: Shown::new() }
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.section.widget()
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        self.section.widget().set_visible(!detail.approvals.is_empty());
        let catalog = self.cx.catalog();
        let people = detail.approvals.iter().flat_map(|approval| &approval.decisions);
        let people: Vec<_> = people.map(|(id, _)| contact(&catalog, *id)).collect();
        if !self.shown.set((detail.approvals.clone(), people.clone())) {
            return;
        }
        let waiting =
            detail.approvals.iter().filter(|a| a.status == ApprovalStatus::Pending).count();
        self.section.set_count(&match waiting {
            0 => String::new(),
            waiting => format!("{waiting} waiting"),
        });
        clear(&self.list);
        let mut people = people.into_iter();
        for approval in &detail.approvals {
            self.list.append(&self.card(approval, &mut people));
        }
    }

    fn card(&self, approval: &Approval, people: &mut impl Iterator<Item = Contact>) -> gtk::Box {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .css_classes(["detail-card"])
            .build();
        let title = if approval.title.is_empty() { "Approval" } else { &approval.title };
        let line = gtk::Box::builder().spacing(8).build();
        let name = value_label(title, false);
        name.set_hexpand(true);
        name.add_css_class("heading");
        line.append(&name);
        line.append(&state(approval.status));
        card.append(&line);
        if let Some(due) = approval.due {
            let date = format::short_date(due, self.cx.today());
            let late = approval.status == ApprovalStatus::Pending && due < self.cx.today();
            let due =
                note(&if late { format!("Due {date}, overdue") } else { format!("Due {date}") });
            if late {
                due.remove_css_class("dimmed");
                due.add_css_class("error");
            }
            card.append(&due);
        }
        for ((_, status), person) in approval.decisions.iter().zip(people) {
            let line = gtk::Box::builder().spacing(7).build();
            line.append(&Avatars::for_contact(&person));
            let name = value_label(&person.name, false);
            name.set_hexpand(true);
            line.append(&name);
            line.append(&state(*status));
            card.append(&line);
        }
        card
    }
}

fn state(status: ApprovalStatus) -> gtk::Label {
    let (text, class) = match status {
        ApprovalStatus::Draft => ("Draft", "dimmed"),
        ApprovalStatus::Pending => ("Waiting", "dimmed"),
        ApprovalStatus::Approved => ("Approved", "success"),
        ApprovalStatus::Rejected => ("Rejected", "error"),
        ApprovalStatus::Canceled => ("Canceled", "dimmed"),
    };
    gtk::Label::builder().label(text).valign(gtk::Align::Start).css_classes([class]).build()
}
