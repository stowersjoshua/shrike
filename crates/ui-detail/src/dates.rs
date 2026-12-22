//! Start, due date and duration, typed as text. Used in the pane and for new tasks.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use jiff::civil::Date;
use model::dates_input::{DateInputError, format_duration, parse_date, parse_duration};
use model::{Schedule, WorkCalendar};
use ui_kit::{describe, format};

use crate::parts::{Trouble, come_back, note};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Start,
    Due,
    Duration,
}

/// Three fields that follow each other: a new start moves the due date, and so on, by the rules
/// in `model::calendar`.
#[derive(Clone)]
pub(crate) struct DatesForm(Rc<Inner>);

struct Inner {
    root: gtk::Box,
    start: gtk::Entry,
    due: gtk::Entry,
    duration: gtk::Entry,
    weekends: gtk::CheckButton,
    meaning: gtk::Label,
    trouble: Trouble,
    calendar: Arc<WorkCalendar>,
    today: Date,
    /// What the fields say together.
    schedule: Cell<Schedule>,
    /// The field being typed in, and the schedule before that.
    typing: Cell<Option<(Part, Schedule)>>,
    /// Why the text in the current field cannot be used.
    refused: RefCell<Option<String>>,
    /// Set while the code, not the user, changes a field.
    filling: Cell<bool>,
}

/// A date in the form that `parse_date` reads back exactly.
fn date_text(date: Option<Date>) -> String {
    date.map(|date| date.strftime("%b %-d, %Y").to_string()).unwrap_or_default()
}

impl DatesForm {
    pub(crate) fn new(schedule: Schedule, calendar: WorkCalendar, today: Date) -> Self {
        let entry = |label: &str, hint: &str, id: &str, width| {
            let entry = gtk::Entry::builder()
                .placeholder_text(hint)
                .width_chars(width)
                .max_width_chars(width)
                .hexpand(true)
                .build();
            entry.set_widget_name(id);
            describe::set_label(&entry, label);
            entry
        };
        let start = entry("Start", "none", "dates-start", 10);
        let due = entry("Due", "fri, +3d, 16", "dates-due", 10);
        let duration = entry("Working time", "2d 4h", "dates-duration", 6);
        let line = gtk::Box::builder().spacing(6).build();
        for (name, entry) in [("Start", &start), ("Due", &due), ("Takes", &duration)] {
            let label = note(name);
            let field = gtk::Box::new(gtk::Orientation::Vertical, 3);
            field.append(&label);
            field.append(entry);
            line.append(&field);
        }
        let weekends = gtk::CheckButton::with_label("Works through weekends");
        weekends.set_widget_name("dates-weekends");
        let meaning = note("");
        let trouble = Trouble::new();
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
        root.append(&line);
        root.append(&meaning);
        root.append(trouble.widget());
        root.append(&weekends);
        let this = Self(Rc::new(Inner {
            root,
            start,
            due,
            duration,
            weekends,
            meaning,
            trouble,
            calendar: Arc::new(calendar),
            today,
            schedule: Cell::new(schedule),
            typing: Cell::new(None),
            refused: RefCell::default(),
            filling: Cell::new(false),
        }));
        this.0.fill(None);
        this.connect();
        this
    }

    fn connect(&self) {
        for (part, entry) in self.0.entries() {
            let weak = Rc::downgrade(&self.0);
            entry.connect_changed(move |entry| {
                if let Some(this) = weak.upgrade()
                    && !this.filling.get()
                {
                    this.typed(part, &entry.text());
                }
            });
            let weak = Rc::downgrade(&self.0);
            let focus = gtk::EventControllerFocus::new();
            focus.connect_leave(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.finish();
                }
            });
            entry.add_controller(focus);
        }
        let weak = Rc::downgrade(&self.0);
        self.0.weekends.connect_toggled(move |button| {
            if let Some(this) = weak.upgrade()
                && !this.filling.get()
            {
                let schedule = this.schedule.get();
                this.schedule.set(this.calendar.set_work_on_weekends(schedule, button.is_active()));
                this.fill(None);
            }
        });
    }

    pub(crate) fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    /// The field most people want to change.
    pub(crate) fn focus_due(&self) {
        self.0.due.grab_focus();
    }

    /// The dates, or why the text in a field cannot be used.
    pub(crate) fn schedule(&self) -> Result<Schedule, String> {
        match self.0.refused.borrow().clone() {
            Some(why) => Err(why),
            None => Ok(self.0.schedule.get()),
        }
    }

    pub(crate) fn set(&self, schedule: Schedule) {
        self.0.typing.set(None);
        self.0.refused.replace(None);
        self.0.schedule.set(schedule);
        self.0.fill(None);
    }
}

impl Inner {
    fn entries(&self) -> [(Part, &gtk::Entry); 3] {
        [(Part::Start, &self.start), (Part::Due, &self.due), (Part::Duration, &self.duration)]
    }

    fn typed(&self, part: Part, text: &str) {
        // Every keystroke starts again from the dates before this field was touched. Otherwise
        // typing 16 would first move the task to the 1st.
        let before = match self.typing.get() {
            Some((same, before)) if same == part => before,
            _ => self.schedule.get(),
        };
        self.typing.set(Some((part, before)));
        let result = self.apply(part, text, before);
        self.refused.replace(result.as_ref().err().cloned());
        self.schedule.set(result.unwrap_or(before));
        self.fill(Some(part));
    }

    fn apply(&self, part: Part, text: &str, before: Schedule) -> Result<Schedule, String> {
        let date = || match parse_date(text, self.today, ui_kit::first_weekday()) {
            Ok(date) => Ok(Some(date)),
            Err(DateInputError::Empty) => Ok(None),
            Err(error) => Err(error.to_string()),
        };
        Ok(match part {
            Part::Start => self.calendar.set_start(before, date()?),
            Part::Due => self.calendar.set_due(before, date()?),
            Part::Duration if text.trim().is_empty() => match before {
                Schedule::Backlog { .. } => Schedule::UNSCHEDULED,
                other => other,
            },
            Part::Duration => {
                let minutes = parse_duration(text)
                    .ok_or("Not a duration. Try 3d, 1d 4h or 0.5d.".to_owned())?;
                self.calendar.set_duration(before, minutes)
            }
        })
    }

    /// Writes the dates into the fields, except the one that is being typed in.
    fn fill(&self, except: Option<Part>) {
        self.filling.set(true);
        let schedule = self.schedule.get();
        for (part, entry) in self.entries() {
            if Some(part) == except {
                continue;
            }
            let text = match part {
                Part::Start => date_text(schedule.start()),
                Part::Due => date_text(schedule.due()),
                Part::Duration => schedule.duration().map(format_duration).unwrap_or_default(),
            };
            if entry.text() != text {
                entry.set_text(&text);
            }
        }
        // A milestone is a point in time.
        self.duration.set_sensitive(!schedule.is_milestone());
        let planned = matches!(schedule, Schedule::Planned { .. });
        // Always there, so that nothing moves while dates are typed.
        self.weekends.set_sensitive(planned);
        self.weekends
            .set_active(matches!(schedule, Schedule::Planned { work_on_weekends: true, .. }));
        self.filling.set(false);
        let refused = self.refused.borrow();
        self.meaning.set_visible(refused.is_none());
        self.meaning.set_text(&meaning(&schedule));
        self.trouble.set(refused.as_deref());
    }

    /// The field is left: from now on it shows what was understood.
    fn finish(&self) {
        if self.refused.borrow().is_none() && self.typing.take().is_some() {
            self.fill(None);
        }
    }
}

fn meaning(schedule: &Schedule) -> String {
    match schedule {
        Schedule::Backlog { .. } => "No dates".to_owned(),
        Schedule::Milestone { due } => {
            format!("Milestone on {}", format::long_date(due.date()))
        }
        Schedule::Planned { start, due, .. } => {
            let day = |date: Date| date.strftime("%a, %b %-d").to_string();
            format!("{} to {}", day(start.date()), day(due.date()))
        }
    }
}

/// Edits the dates next to a value. Enter and a click elsewhere apply them, Escape does not.
pub(crate) fn dates_popover(
    schedule: Schedule,
    calendar: WorkCalendar,
    today: Date,
    apply: impl Fn(Schedule) + 'static,
) -> gtk::Popover {
    let form = DatesForm::new(schedule, calendar, today);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["detail-editor"])
        .build();
    content.append(form.widget());
    let none = ui_kit::chip_button("No dates");
    none.set_halign(gtk::Align::Start);
    none.connect_clicked({
        let form = form.clone();
        move |_| form.set(Schedule::Backlog { duration: form.0.schedule.get().duration() })
    });
    content.append(&none);
    let popover = gtk::Popover::builder()
        .child(&content)
        .has_arrow(false)
        .css_classes(["picker"])
        .width_request(320)
        .build();
    let given_up = Rc::new(Cell::new(false));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed({
        let (popover, given_up, form) = (popover.downgrade(), given_up.clone(), form.clone());
        move |controller, key, _, _| {
            let Some(popover) = popover.upgrade() else { return glib::Propagation::Proceed };
            match key {
                gdk::Key::Escape => given_up.set(true),
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    // Enter on a button presses the button.
                    let focus = controller.widget().and_then(|w| w.root()).and_then(|r| r.focus());
                    if focus.is_some_and(|f| f.is::<gtk::Button>() || f.is::<gtk::CheckButton>()) {
                        return glib::Propagation::Proceed;
                    }
                    if form.schedule().is_err() {
                        return glib::Propagation::Stop;
                    }
                }
                _ => return glib::Propagation::Proceed,
            }
            popover.popdown();
            glib::Propagation::Stop
        }
    });
    content.add_controller(keys);
    popover.connect_show({
        let form = form.clone();
        move |_| form.focus_due()
    });
    popover.connect_closed(move |popover| {
        if given_up.get() {
            return;
        }
        match form.schedule() {
            Ok(new) if new != schedule => apply(new),
            Ok(_) => {}
            Err(_) => come_back(popover),
        }
    });
    popover
}
