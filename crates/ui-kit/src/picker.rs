//! Popovers to choose a person, a status, a folder or a date by typing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use jiff::civil::Date;
use model::dates_input::{DateInputError, parse_date};
use model::search::{self, Candidate};
use model::{Catalog, ContactId, DateRange, FolderId, Importance, StatusId, WorkflowId};

use crate::{Clock, Mark, Row, SearchList, chip_button, chip_row, first_weekday, format, places};

/// One thing to choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice<T> {
    pub value: T,
    pub mark: Mark,
    pub title: String,
    pub detail: String,
}

impl<T> Choice<T> {
    pub fn new(value: T, mark: Mark, title: impl Into<String>) -> Self {
        Self { value, mark, title: title.into(), detail: String::new() }
    }
}

/// Whether choosing closes the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Choosing closes the picker.
    One,
    /// Each choice is switched on or off, and the picker stays open.
    Many,
}

/// A picker for any list. `on_pick` gets all chosen values each time they change.
pub fn picker<T: Clone + PartialEq + 'static>(
    placeholder: &str,
    choices: Vec<Choice<T>>,
    selected: Vec<T>,
    pick: Pick,
    on_pick: impl Fn(&[T]) + 'static,
) -> gtk::Popover {
    let list = SearchList::new(placeholder, 320);
    let popover = popover(list.widget());
    popover.set_width_request(300);
    let selected = Rc::new(RefCell::new(selected));
    let shown = Rc::new(RefCell::new(Vec::new()));
    let texts: Vec<_> = choices.iter().map(|c| format!("{} {}", c.title, c.detail)).collect();
    let choices = Rc::new(choices);

    let rows = {
        let (choices, selected, shown) = (choices.clone(), selected.clone(), shown.clone());
        move |query: &str| {
            let candidates = texts.iter().map(|title| Candidate { title, recent: None });
            let found = search::rank(query, candidates, texts.len());
            let selected = selected.borrow();
            let rows = found
                .iter()
                .filter_map(|at| choices.get(*at))
                .map(|choice| Row {
                    mark: choice.mark.clone(),
                    title: choice.title.clone(),
                    detail: choice.detail.clone(),
                    keys: String::new(),
                    checked: selected.contains(&choice.value),
                })
                .collect();
            shown.replace(found);
            rows
        }
    };
    list.set_rows(rows(""));
    let rows = Rc::new(rows);
    // The popover owns the list, so the closures must not own it as well.
    let weak = Rc::new(list.clone());
    list.on_query({
        let (list, rows) = (Rc::downgrade(&weak), rows.clone());
        move |query| {
            if let Some(list) = list.upgrade() {
                list.set_rows(rows(query));
            }
        }
    })
    .tie(&popover);
    list.on_activate({
        let list = weak;
        let popover = popover.downgrade();
        move |at| {
            let choice = shown.borrow().get(at).and_then(|at| choices.get(*at)).cloned();
            let Some(choice) = choice else { return };
            match pick {
                Pick::One => {
                    selected.replace(vec![choice.value]);
                    if let Some(popover) = popover.upgrade() {
                        popover.popdown();
                    }
                }
                Pick::Many => {
                    let mut selected = selected.borrow_mut();
                    match selected.iter().position(|value| *value == choice.value) {
                        Some(at) => {
                            selected.remove(at);
                        }
                        None => selected.push(choice.value),
                    }
                }
            }
            let now = selected.borrow().clone();
            on_pick(&now);
            if pick == Pick::Many {
                list.update_rows(rows(&list.entry().text()));
            }
        }
    })
    .tie(&popover);
    let entry = list.entry().clone();
    popover.connect_show(move |_| {
        entry.grab_focus();
    });
    popover
}

/// Active people by name; the chosen ones and the signed-in user on top.
pub fn person_picker(
    catalog: &Catalog,
    selected: Vec<ContactId>,
    pick: Pick,
    on_pick: impl Fn(&[ContactId]) + 'static,
) -> gtk::Popover {
    let mut people: Vec<_> = catalog
        .contacts
        .values()
        .filter(|contact| contact.active || selected.contains(&contact.id))
        .collect();
    people.sort_by_key(|contact| {
        let chosen = selected.contains(&contact.id);
        let name = contact.name.to_lowercase();
        (!chosen, catalog.me != Some(contact.id), contact.is_group, name, contact.id)
    });
    let choices = people
        .into_iter()
        .map(|contact| Choice {
            detail: match contact {
                c if catalog.me == Some(c.id) => "me".into(),
                c if c.is_group => "group".into(),
                _ => String::new(),
            },
            ..Choice::new(contact.id, Mark::Person(contact.clone()), &contact.name)
        })
        .collect();
    picker("Find a person", choices, selected, pick, on_pick)
}

/// The statuses of these workflows. Hidden ones are left out unless already selected.
pub fn status_picker(
    catalog: &Catalog,
    workflows: &[WorkflowId],
    selected: Vec<StatusId>,
    pick: Pick,
    on_pick: impl Fn(&[StatusId]) + 'static,
) -> gtk::Popover {
    let mut choices = Vec::new();
    for workflow in workflows.iter().filter_map(|id| catalog.workflows.get(id)) {
        for status in workflow.statuses.iter().filter_map(|id| catalog.statuses.get(id)) {
            if status.hidden && !selected.contains(&status.id) {
                continue;
            }
            choices.push(Choice {
                detail: if workflows.len() > 1 { workflow.name.clone() } else { String::new() },
                ..Choice::new(status.id, Mark::Status(status.color), &status.name)
            });
        }
    }
    picker("Find a status", choices, selected, pick, on_pick)
}

/// All folders and projects, each with its location; the chosen ones on top.
pub fn folder_picker(
    catalog: &Catalog,
    selected: Vec<FolderId>,
    pick: Pick,
    on_pick: impl Fn(&[FolderId]) + 'static,
) -> gtk::Popover {
    let mut choices: Vec<_> = catalog
        .folders
        .values()
        .map(|folder| Choice {
            detail: places::location(catalog, folder.id),
            ..Choice::new(folder.id, Mark::Icon(places::icon(&folder.kind)), &folder.title)
        })
        .collect();
    choices.sort_by_cached_key(|c| {
        (!selected.contains(&c.value), c.title.to_lowercase(), c.detail.clone(), c.value)
    });
    let popover = picker("Find a folder or project", choices, selected, pick, on_pick);
    popover.set_width_request(420);
    popover
}

pub fn importance_picker(
    selected: Vec<Importance>,
    pick: Pick,
    on_pick: impl Fn(&[Importance]) + 'static,
) -> gtk::Popover {
    let choices = [Importance::High, Importance::Normal, Importance::Low]
        .into_iter()
        .map(|value| Choice::new(value, Mark::None, importance_text(value)))
        .collect();
    picker("Importance", choices, selected, pick, on_pick)
}

pub fn importance_text(importance: Importance) -> &'static str {
    match importance {
        Importance::High => "High",
        Importance::Normal => "Normal",
        Importance::Low => "Low",
    }
}

pub fn date_range_picker(
    selected: Option<DateRange>,
    on_pick: impl Fn(DateRange) + 'static,
) -> gtk::Popover {
    let choices = [
        DateRange::Overdue,
        DateRange::Today,
        DateRange::ThisWeek,
        DateRange::NextWeek,
        DateRange::ThisMonth,
        DateRange::NextDays(14),
    ]
    .into_iter()
    .map(|range| Choice::new(range, Mark::None, range_text(range)))
    .collect();
    picker("When", choices, selected.into_iter().collect(), Pick::One, move |ranges| {
        if let Some(range) = ranges.first() {
            on_pick(*range);
        }
    })
}

pub fn range_text(range: DateRange) -> String {
    match range {
        DateRange::Overdue => "overdue".into(),
        DateRange::Today => "today".into(),
        DateRange::ThisWeek => "this week".into(),
        DateRange::NextWeek => "next week".into(),
        DateRange::ThisMonth => "this month".into(),
        DateRange::NextDays(days) => format!("in the next {days} days"),
        DateRange::Between(from, to) => match (from, to) {
            (Some(from), Some(to)) => format!("{from} to {to}"),
            (Some(from), None) => format!("from {from}"),
            (None, Some(to)) => format!("until {to}"),
            (None, None) => "any time".into(),
        },
    }
}

/// Choose a date by typing (`fri`, `+3d`, `16`, `2027-01-04`) or from a calendar.
/// `clear` offers a button that picks no date.
pub fn date_picker(
    clock: &Clock,
    selected: Option<Date>,
    clear: bool,
    on_pick: impl Fn(Option<Date>) + 'static,
) -> gtk::Popover {
    let today = clock.today();
    let entry = gtk::Entry::builder()
        .placeholder_text("fri, +3d, 16 or 2027-01-04")
        .activates_default(false)
        .build();
    crate::describe::set_label(&entry, "Date");
    if let Some(date) = selected {
        entry.set_text(&date.to_string());
    }
    let meaning =
        gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dimmed", "caption"]).build();
    let calendar = gtk::Calendar::new();
    let quick = chip_row();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["date-picker"])
        .build();
    content.append(&entry);
    content.append(&meaning);
    content.append(&quick);
    content.append(&calendar);
    let popover = popover(&fit_narrow(&content));

    let show = {
        let (meaning, calendar) = (meaning.clone(), calendar.clone());
        let busy = Rc::new(Cell::new(false));
        move |date: Result<Option<Date>, DateInputError>| {
            if busy.replace(true) {
                return;
            }
            match date {
                Ok(Some(date)) => {
                    meaning.set_text(&format::long_date(date));
                    select_day(&calendar, date);
                }
                Err(error) if error != DateInputError::Empty => {
                    meaning.set_text(&error.to_string());
                }
                Ok(None) | Err(_) => {
                    meaning.set_text("No date");
                    select_day(&calendar, today);
                }
            }
            busy.set(false);
        }
    };
    show(Ok(selected));
    entry.connect_changed({
        let show = show.clone();
        move |entry| {
            show(parse_date(&entry.text(), today, first_weekday()).map(Some));
        }
    });

    let on_pick = Rc::new(on_pick);
    let choose = {
        let popover = popover.downgrade();
        move |date: Option<Date>| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            on_pick(date);
        }
    };
    entry.connect_activate({
        let choose = choose.clone();
        move |entry| match parse_date(&entry.text(), today, first_weekday()) {
            Ok(date) => choose(Some(date)),
            Err(DateInputError::Empty) if clear => choose(None),
            Err(_) => entry.add_css_class("error"),
        }
    });
    entry.connect_text_notify(|entry| entry.remove_css_class("error"));
    calendar.connect_day_selected({
        let choose = choose.clone();
        let popover = popover.downgrade();
        move |calendar| {
            // Also emitted when the typed date moves the calendar; only a click has the focus.
            let clicked = popover.upgrade().and_then(|p| p.root()).and_then(|r| r.focus());
            if clicked.is_some_and(|focus| focus.is_ancestor(calendar) || focus == *calendar) {
                choose(selected_day(calendar));
            }
        }
    });
    for (label, text) in [("Today", "t"), ("Tomorrow", "tom"), ("Next Monday", "mon")] {
        let date = parse_date(text, today, first_weekday()).ok();
        let button = chip_button(label);
        let choose = choose.clone();
        button.connect_clicked(move |_| choose(date));
        quick.append(&button);
    }
    if clear {
        let button = chip_button("No date");
        button.connect_clicked(move |_| choose(None));
        quick.append(&button);
    }
    popover.connect_show(move |_| {
        entry.grab_focus();
    });
    popover
}

fn select_day(calendar: &gtk::Calendar, date: Date) {
    if selected_day(calendar) == Some(date) {
        return;
    }
    let day = glib::DateTime::from_local(
        date.year().into(),
        date.month().into(),
        date.day().into(),
        12,
        0,
        0.0,
    );
    if let Ok(day) = day {
        calendar.set_date(&day);
    }
}

fn selected_day(calendar: &gtk::Calendar) -> Option<Date> {
    let day = calendar.date();
    Date::new(
        i16::try_from(day.year()).ok()?,
        i8::try_from(day.month()).ok()?,
        i8::try_from(day.day_of_month()).ok()?,
    )
    .ok()
}

pub(crate) fn popover(content: &impl IsA<gtk::Widget>) -> gtk::Popover {
    gtk::Popover::builder().child(content).has_arrow(false).css_classes(["picker"]).build()
}

/// The narrowest window.
const NARROWEST: i32 = 360;
/// The most that fits into it, because a popover has a border.
const NARROW: i32 = 350;

/// For the content of a popover: never wider than the narrowest window, also with large text, and
/// [`pop_at`] gives it more in a wider one. What is inside has to be able to wrap, such as a
/// [`chip_row`].
pub fn fit_narrow(content: &impl IsA<gtk::Widget>) -> adw::Clamp {
    adw::Clamp::builder()
        .maximum_size(NARROW)
        .tightening_threshold(NARROW)
        .unit(adw::LengthUnit::Px)
        .child(content)
        .build()
}

/// GTK puts a line between two sections of a menu, but only a moment after the menu has opened.
/// The menu is higher then. In a place that has become too small, GTK would close it, so there has
/// to be room for the lines from the start: 13 pixels each in Adwaita, and a little to spare.
const SECTION_LINE: i32 = 16;

fn height_of_lines(popover: &gtk::Popover) -> i32 {
    let menu = popover.downcast_ref::<gtk::PopoverMenu>().and_then(|menu| menu.menu_model());
    menu.map_or(0, |menu| (menu.n_items() - 1).max(0) * SECTION_LINE)
}

/// A place further up if the popover fits neither below nor above this one. GTK would squeeze it,
/// and the last entries of a menu would be out of sight. `more` is how much it will still grow.
fn with_room(
    popover: &gtk::Popover,
    parent: &impl IsA<gtk::Widget>,
    at: gdk::Rectangle,
    more: i32,
) -> gdk::Rectangle {
    let window = parent.root().and_upcast::<gtk::Widget>();
    let corner = gtk::graphene::Point::new(at.x() as f32, at.y() as f32);
    let above = window.as_ref().and_then(|w| Some((parent.compute_point(w, &corner)?, w.height())));
    let Some((above, room)) = above.map(|(point, height)| (point.y() as i32, height)) else {
        return at;
    };
    // The shadow belongs to the popover but not to its content, and needs no room.
    let Some(content) = popover.first_child() else { return at };
    let wanted = content.measure(gtk::Orientation::Vertical, -1).1 + more;
    let below = room - above - at.height();
    if wanted <= below || wanted <= above {
        return at;
    }
    // The popover begins where a line of one pixel ends, which has to be inside the window.
    let line = (room - wanted - 1).max(0);
    gdk::Rectangle::new(at.x(), at.y() + line - above, at.width(), 1)
}

/// Opens a popover at a widget, or at a rectangle inside it, and lets go of it when it closes.
/// Use it for pickers that are built when they are needed.
pub fn pop_at(popover: &gtk::Popover, parent: &impl IsA<gtk::Widget>, at: Option<gdk::Rectangle>) {
    // A list inside that wants to grow would otherwise make the parent grow.
    popover.set_vexpand(false);
    popover.set_hexpand(false);
    popover.set_parent(parent);
    popover.set_pointing_to(at.as_ref());
    popover.set_position(gtk::PositionType::Bottom);
    popover.set_halign(gtk::Align::Start);
    // One that asks for more than there is would be cut off.
    let room = parent.root().and_upcast::<gtk::Widget>().map_or(0, |window| window.width());
    if room > 0 && popover.width_request() > room {
        popover.set_width_request(room);
    }
    if let Some(clamp) = popover.child().and_downcast::<adw::Clamp>() {
        let scaled = adw::LengthUnit::Sp.to_px(f64::from(NARROW), Some(&popover.settings()));
        let most = (scaled as i32).min(room - (NARROWEST - NARROW)).max(NARROW);
        clamp.set_maximum_size(most);
        clamp.set_tightening_threshold(most);
    }
    popover.connect_closed(|popover| {
        // Not at once: a click inside is still being handled.
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
    let Some(at) = at else { return };
    // It has a size only now. Nothing was drawn yet.
    let lines = height_of_lines(popover);
    popover.set_pointing_to(Some(&with_room(popover, parent, at, lines)));
    if lines == 0 {
        return;
    }
    let (popover, parent) = (popover.downgrade(), parent.as_ref().downgrade());
    glib::idle_add_local_once(move || {
        if let (Some(popover), Some(parent)) = (popover.upgrade(), parent.upgrade())
            && popover.is_mapped()
        {
            popover.set_pointing_to(Some(&with_room(&popover, &parent, at, 0)));
        }
    });
}
