//! Changes that every view offers for some tasks. One choice for many tasks is one batch, so one
//! undo.

use std::rc::Rc;

use gtk::prelude::*;
use model::dates_input::{DurationInputError, read_duration};
use model::{Catalog, Edit, EditBatch, MINUTES_PER_DAY, Schedule, StatusGroup, Task, limits};

use crate::{
    Edits, LiveData, ViewContext, announce, chip_button, chip_row, describe, format, picker,
};

/// A batch and what to say when it is stored.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub done: String,
    pub batch: EditBatch,
}

impl Change {
    /// `None` if there is nothing to change, so that no empty step gets into the undo history.
    pub fn new(what: &str, tasks: usize, edits: Vec<Edit>) -> Option<Self> {
        if edits.is_empty() {
            return None;
        }
        let done = match tasks {
            1 => what.to_owned(),
            many => format!("{what} for {many} tasks"),
        };
        Some(Self { batch: EditBatch { label: done.clone(), edits }, done })
    }

    /// One edit per task that `edit` has something to change on.
    pub fn each(what: &str, tasks: &[Task], edit: impl Fn(&Task) -> Option<Edit>) -> Option<Self> {
        let edits: Vec<_> = tasks.iter().filter_map(edit).collect();
        Self::new(what, edits.len(), edits)
    }
}

/// Stores a change, if there is one, and says so.
pub fn submit(edits: &Edits, change: Option<Change>) {
    if let Some(change) = change {
        edits.submit(change.done, change.batch);
    }
}

/// The tasks as they are now. A picker can be open for a while, and dates and fields with several
/// values are stored as a whole, so that old ones would undo what a colleague changed.
pub fn current(tasks: &[Task], data: &LiveData) -> Vec<Task> {
    tasks.iter().map(|task| data.task(task.id).unwrap_or_else(|| task.clone())).collect()
}

/// Marks tasks as done, each with the first completed status of its own workflow.
pub fn complete(tasks: &[Task], catalog: &Catalog) -> Option<Change> {
    let what = match tasks {
        [task] => format!("Completed “{}”", task.title),
        _ => "Completed".to_owned(),
    };
    Change::each(&what, tasks, |task| {
        let workflow = catalog.statuses.get(&task.status)?.workflow;
        let statuses = &catalog.workflows.get(&workflow)?.statuses;
        let done = statuses
            .iter()
            .filter_map(|id| catalog.statuses.get(id))
            .find(|status| status.group == StatusGroup::Completed && !status.hidden)?;
        (task.status != done.id).then_some(Edit::SetStatus(task.id, done.id))
    })
}

/// Without asking first: there is an Undo button, and the recycle bin.
pub fn delete(tasks: &[Task]) -> Option<Change> {
    let what = match tasks {
        [task] => format!("Moved “{}” to the recycle bin", task.title),
        many => format!("Moved {} tasks to the recycle bin", many.len()),
    };
    let edits: Vec<_> = tasks.iter().map(|task| Edit::DeleteTask(task.id)).collect();
    // The number is in the sentence already.
    Change::new(&what, 1, edits)
}

/// Moves tasks by working days, keeping their durations. Tasks without dates stay as they are.
pub fn shift(tasks: &[Task], days: i64, catalog: &Catalog) -> Option<Change> {
    let count = format::count(usize::try_from(days.unsigned_abs()).unwrap_or(0), "working day");
    let direction = if days < 0 { "earlier" } else { "later" };
    schedules(&format!("Moved {count} {direction}"), tasks, |schedule| {
        catalog.calendar.move_by(schedule, days)
    })
}

/// Gives tasks other dates. Tasks that have them already stay as they are.
pub fn schedules(what: &str, tasks: &[Task], to: impl Fn(Schedule) -> Schedule) -> Option<Change> {
    Change::each(what, tasks, |task| {
        let new = to(task.schedule);
        (new != task.schedule).then_some(Edit::SetSchedule(task.id, new))
    })
}

/// Working days to move by, from text such as `3`, `-2d` or `1w`. The error says what to type
/// instead.
pub fn read_shift(text: &str) -> Result<i64, String> {
    let text = text.trim();
    let (sign, rest) = match text.strip_prefix(['-', '−']) {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    match read_duration(rest) {
        Ok(minutes) if minutes > 0 && minutes % MINUTES_PER_DAY == 0 => {
            Ok(sign * minutes / MINUTES_PER_DAY)
        }
        Err(error @ DurationInputError::TooLong) => Err(error.to_string()),
        _ => Err("Not a number of whole working days. Try 3, -2 or 1w.".to_owned()),
    }
}

/// Why these tasks cannot move that far, if Wrike would refuse it.
fn too_far(tasks: &[Task], days: i64, catalog: &Catalog) -> Option<String> {
    let moved = tasks.iter().map(|task| catalog.calendar.move_by(task.schedule, days));
    moved.filter_map(|schedule| limits::passed(&schedule)).next().map(|limit| format!("{limit}."))
}

const SHIFT_HINT: &str = "Working days. A minus moves to earlier dates.";

/// Moves dates by a number of working days that is typed or clicked.
pub fn shift_picker(tasks: Vec<Task>, cx: &ViewContext) -> gtk::Popover {
    let entry = gtk::Entry::builder().placeholder_text("3, -2 or 1w").build();
    describe::set_label(&entry, "Working days to move by");
    let hint = gtk::Label::builder()
        .label(SHIFT_HINT)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dimmed", "caption"])
        .build();
    let quick = chip_row();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["date-picker"])
        .build();
    content.append(&entry);
    content.append(&hint);
    content.append(&quick);
    let popover = picker::popover(&picker::fit_narrow(&content));
    // The place of the hint says what is wrong, so that nothing moves.
    let explain = {
        let (entry, hint) = (entry.downgrade(), hint.downgrade());
        move |why: Option<&str>| {
            let (Some(entry), Some(hint)) = (entry.upgrade(), hint.upgrade()) else { return };
            hint.set_text(why.unwrap_or(SHIFT_HINT));
            if let Some(why) = why {
                entry.add_css_class("error");
                hint.set_css_classes(&["error", "caption"]);
                announce(&hint, why);
            } else {
                entry.remove_css_class("error");
                hint.set_css_classes(&["dimmed", "caption"]);
            }
        }
    };
    let apply = {
        let (edits, data) = (cx.edits.clone(), cx.data.clone());
        let catalog = cx.data.catalog();
        let (popover, explain) = (popover.downgrade(), explain.clone());
        Rc::new(move |days: i64| {
            let tasks = current(&tasks, &data);
            if let Some(why) = too_far(&tasks, days, &catalog) {
                explain(Some(&why));
                return;
            }
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            submit(&edits, shift(&tasks, days, &catalog));
        })
    };
    entry.connect_changed({
        let explain = explain.clone();
        move |_| explain(None)
    });
    entry.connect_activate({
        let apply = apply.clone();
        move |entry| match read_shift(&entry.text()) {
            Ok(days) => apply(days),
            Err(why) => explain(Some(&why)),
        }
    });
    for (label, days) in [("−1 week", -5), ("−1 day", -1), ("+1 day", 1), ("+1 week", 5)] {
        let button = chip_button(label);
        let apply = apply.clone();
        button.connect_clicked(move |_| apply(days));
        quick.append(&button);
    }
    popover.connect_show(move |_| {
        entry.grab_focus();
    });
    popover
}
