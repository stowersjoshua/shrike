//! What this task waits for, and what waits for it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use model::dates_input::{DurationInputError, format_duration};
use model::{Color, Edit, Link, LinkId, LinkKind, Task, TaskDetail, replay};
use ui_kit::{Swatch, describe, fit_narrow, icon_button, pop_at, read_lag};

use crate::cx::Cx;
use crate::parts::{Section, Shown, Trouble, arrange, come_back, link_button, note};
use crate::task_picker::task_picker;

pub(crate) struct Links(Rc<Inner>);

struct Inner {
    cx: Rc<Cx>,
    section: Section,
    list: gtk::Box,
    empty: gtk::Label,
    add: gtk::Button,
    rows: RefCell<HashMap<LinkId, Row>>,
}

struct Row {
    root: gtk::Box,
    shown: Shown<Line>,
}

#[derive(Clone, Debug, PartialEq)]
struct Line {
    link: Link,
    /// The other task comes first.
    after: bool,
    title: String,
    color: Color,
}

const KINDS: [LinkKind; 4] = [
    LinkKind::FinishToStart,
    LinkKind::StartToStart,
    LinkKind::FinishToFinish,
    LinkKind::StartToFinish,
];

fn short(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::FinishToStart => "FS",
        LinkKind::StartToStart => "SS",
        LinkKind::FinishToFinish => "FF",
        LinkKind::StartToFinish => "SF",
    }
}

fn long(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::FinishToStart => "Finish to start",
        LinkKind::StartToStart => "Start to start",
        LinkKind::FinishToFinish => "Finish to finish",
        LinkKind::StartToFinish => "Start to finish",
    }
}

/// "FS", "FS + 2d" or "SS − 1d".
fn kind_text(link: &Link) -> String {
    match link.lag {
        0 => short(link.kind).to_owned(),
        lag if lag < 0 => format!("{} − {}", short(link.kind), format_duration(-lag)),
        lag => format!("{} + {}", short(link.kind), format_duration(lag)),
    }
}

/// Working minutes from "2d", "-1d 4h" or nothing, or what to type instead.
fn typed_lag(text: &str) -> Result<i64, &'static str> {
    read_lag(text).map_err(|error| match error {
        DurationInputError::NotUnderstood => "Not a duration. Try 2d, 4h or -1d.",
        DurationInputError::TooLong => "Too long. A lag can have up to 3,749 working days.",
    })
}

impl Links {
    pub(crate) fn new(cx: &Rc<Cx>) -> Self {
        let section = Section::new("Dependencies", "detail-links");
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let empty = note("Not linked to other tasks");
        section.body().append(&list);
        section.body().append(&empty);
        let add = section.action("list-add-symbolic", "Link to another task", "detail-add-link");
        let this =
            Rc::new(Inner { cx: cx.clone(), section, list, empty, add, rows: RefCell::default() });
        let weak = Rc::downgrade(&this);
        this.add.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                this.choose_side(button);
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

    pub(crate) fn add(&self) {
        self.0.choose_side(&self.0.add);
    }

    pub(crate) fn update(&self, detail: &TaskDetail) {
        let this = &self.0;
        let catalog = this.cx.catalog();
        let mut lines: Vec<_> = detail
            .links
            .iter()
            .map(|(link, other)| Line {
                link: *link,
                after: link.successor == detail.task.id,
                title: other.title.clone(),
                color: catalog.statuses.get(&other.status).map_or(Color::NEUTRAL, |s| s.color),
            })
            .collect();
        lines.sort_by_key(|line| (!line.after, line.link.id));
        let mut wanted = Vec::new();
        for line in &lines {
            let mut rows = this.rows.borrow_mut();
            let row = rows.entry(line.link.id).or_insert_with(|| Row {
                root: gtk::Box::builder().spacing(4).css_classes(["detail-row"]).build(),
                shown: Shown::new(),
            });
            if row.shown.set(line.clone()) {
                this.fill(&row.root, line);
            }
            wanted.push(row.root.clone().upcast());
        }
        arrange(&this.list, &wanted);
        this.rows.borrow_mut().retain(|id, _| lines.iter().any(|line| line.link.id == *id));
        this.empty.set_visible(lines.is_empty());
    }
}

impl Inner {
    fn fill(self: &Rc<Self>, root: &gtk::Box, line: &Line) {
        while let Some(old) = root.first_child() {
            root.remove(&old);
        }
        let (arrow, word) = if line.after { ("←", "after") } else { ("→", "before") };
        let side = gtk::Label::builder()
            .label(format!("{arrow} {word}"))
            .xalign(0.0)
            .width_chars(8)
            .css_classes(["dimmed"])
            .build();
        root.append(&side);
        root.append(&Swatch::new(line.color));
        let link = line.link;
        let other = if line.after { link.predecessor } else { link.successor };
        let open = link_button(&line.title);
        let cx = self.cx.clone();
        open.connect_clicked(move |_| cx.view.navigate.open_task(other));
        root.append(&open);
        let kind = gtk::Button::builder()
            .label(kind_text(&link))
            .css_classes(["flat", "detail-kind"])
            .valign(gtk::Align::Center)
            .tooltip_text(long(link.kind))
            .build();
        describe::set_label(
            &kind,
            &format!("Kind of link to {}: {}", line.title, kind_text(&link)),
        );
        let weak = Rc::downgrade(self);
        kind.connect_clicked(move |button| {
            if let Some(this) = weak.upgrade() {
                pop_at(&this.link_editor(link), button, None);
            }
        });
        root.append(&kind);
        let remove =
            icon_button("window-close-symbolic", &format!("Remove the link to {}", line.title));
        remove.add_css_class("detail-remove");
        let cx = self.cx.clone();
        remove.connect_clicked(move |_| cx.submit("Link removed", Edit::RemoveLink(link.id)));
        root.append(&remove);
    }

    /// Kind and lag of a link. Enter and a click elsewhere apply them, Escape does not.
    fn link_editor(self: &Rc<Self>, link: Link) -> gtk::Popover {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["detail-editor"])
            .build();
        let kind = Rc::new(Cell::new(link.kind));
        let mut first: Option<gtk::CheckButton> = None;
        for option in KINDS {
            let button =
                gtk::CheckButton::builder().label(long(option)).active(option == link.kind).build();
            button.set_group(first.as_ref());
            first.get_or_insert_with(|| button.clone());
            let kind = kind.clone();
            button.connect_toggled(move |button| {
                if button.is_active() {
                    kind.set(option);
                }
            });
            content.append(&button);
        }
        let entry = gtk::Entry::builder().placeholder_text("0d").width_chars(8).build();
        if link.lag != 0 {
            entry.set_text(&format_duration(link.lag));
        }
        describe::set_label(&entry, "Lag");
        entry.set_widget_name("link-lag");
        let line = gtk::Box::builder().spacing(8).margin_top(4).build();
        line.append(&gtk::Label::new(Some("Lag")));
        line.append(&entry);
        content.append(&line);
        content.append(&note("Working time between the two, such as 2d. −1d lets them overlap."));
        let trouble = Trouble::new();
        content.append(trouble.widget());
        let popover = gtk::Popover::builder()
            .child(&fit_narrow(&content))
            .has_arrow(false)
            .css_classes(["picker"])
            .width_request(260)
            .build();

        let given_up = Rc::new(Cell::new(false));
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let (popover, given_up, entry) = (popover.downgrade(), given_up.clone(), entry.clone());
            let trouble = trouble.clone();
            move |_, key, _, _| {
                match key {
                    gdk::Key::Escape => given_up.set(true),
                    gdk::Key::Return | gdk::Key::KP_Enter => {
                        if let Err(why) = typed_lag(&entry.text()) {
                            trouble.set(Some(why));
                            return glib::Propagation::Stop;
                        }
                    }
                    _ => return glib::Propagation::Proceed,
                }
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                glib::Propagation::Stop
            }
        });
        content.add_controller(keys);
        popover.connect_show({
            let entry = entry.clone();
            move |_| {
                entry.grab_focus();
            }
        });
        let cx = self.cx.clone();
        popover.connect_closed(move |popover| {
            if given_up.get() {
                return;
            }
            let lag = match typed_lag(&entry.text()) {
                Ok(lag) => lag,
                Err(why) => {
                    trouble.set(Some(why));
                    come_back(popover);
                    return;
                }
            };
            let new = Link { kind: kind.get(), lag, ..link };
            if new != link {
                let edit = Edit::ChangeLink { link: link.id, kind: new.kind, lag };
                cx.submit(format!("Link changed to {}", kind_text(&new)), edit);
            }
        });
        popover
    }

    /// Asks which of the two comes first, then for the other task.
    fn choose_side(self: &Rc<Self>, at: &gtk::Button) {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["detail-menu"])
            .build();
        let popover = gtk::Popover::builder()
            .child(&content)
            .has_arrow(false)
            .css_classes(["picker"])
            .build();
        for (label, id, after) in [
            ("This task waits for…", "link-after", true),
            ("Another task waits for this one…", "link-before", false),
        ] {
            let text = gtk::Label::builder().label(label).xalign(0.0).build();
            let button = gtk::Button::builder().child(&text).css_classes(["flat"]).build();
            button.set_widget_name(id);
            let (weak, popover, at) = (Rc::downgrade(self), popover.downgrade(), at.clone());
            button.connect_clicked(move |_| {
                if let Some(popover) = popover.upgrade() {
                    popover.popdown();
                }
                let (weak, at) = (weak.clone(), at.clone());
                // The menu has to be gone before another popover can take the focus.
                glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
                    if let Some(this) = weak.upgrade() {
                        this.choose_other(&at, after);
                    }
                });
            });
            content.append(&button);
        }
        pop_at(&popover, at, None);
    }

    fn choose_other(self: &Rc<Self>, at: &gtk::Button, after: bool) {
        let Some(detail) = self.cx.detail() else { return };
        let mut without = vec![detail.task.id];
        without.extend(detail.links.iter().filter_map(|(link, other)| {
            ((link.successor == detail.task.id) == after).then_some(other.id)
        }));
        let hint = if after { "Wait for which task?" } else { "Which task waits for this one?" };
        let cx = self.cx.clone();
        let popover = task_picker(self.cx.data(), hint, without, move |other, _| {
            let (cx, detail) = (cx.clone(), detail.clone());
            glib::spawn_future_local(async move {
                let other = match cx.backend().detail(other).await {
                    Ok(found) => found.task,
                    // Submitting explains it.
                    Err(_) => Task { id: other, ..detail.task.clone() },
                };
                let (predecessor, successor) =
                    if after { (&other, &detail.task) } else { (&detail.task, &other) };
                // Milestones and tasks with one date cannot be linked at both ends. Take the
                // first kind that is possible, and leave it to the backend to say if none is.
                let kind = KINDS
                    .into_iter()
                    .find(|kind| replay::check_link(&[], predecessor, successor, *kind).is_ok())
                    .unwrap_or_default();
                let done = format!("“{}” waits for “{}”", successor.title, predecessor.title);
                let edit = Edit::AddLink {
                    predecessor: predecessor.id,
                    successor: successor.id,
                    kind,
                    lag: 0,
                };
                cx.submit(done, edit);
            });
        });
        pop_at(&popover, at, None);
    }
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use model::TaskId;

    use super::*;

    #[test]
    fn cap_task_detail__fields_show_kind_and_lag_of_a_link() {
        let link = |kind, lag| Link {
            id: LinkId(1),
            predecessor: TaskId(1),
            successor: TaskId(2),
            kind,
            lag,
        };
        assert_eq!(kind_text(&link(LinkKind::FinishToStart, 0)), "FS");
        assert_eq!(kind_text(&link(LinkKind::FinishToStart, 960)), "FS + 2d");
        assert_eq!(kind_text(&link(LinkKind::StartToStart, -480)), "SS − 1d");
    }

    #[test]
    fn cap_task_detail__fields_read_a_typed_lag() {
        assert_eq!(typed_lag(""), Ok(0));
        assert_eq!(typed_lag("2d"), Ok(960));
        assert_eq!(typed_lag("+4h"), Ok(240));
        assert_eq!(typed_lag("−1d"), Ok(-480));
        assert_eq!(typed_lag(&format_duration(-1200)), Ok(-1200));
        assert!(typed_lag("soon").is_err_and(|why| why.starts_with("Not a duration.")));
        assert!(typed_lag("99999d").is_err_and(|why| why.starts_with("Too long.")));
    }
}
