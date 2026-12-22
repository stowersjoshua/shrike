//! Pickers for one property of some tasks, opened from a cell or from the bar for many tasks.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use model::{Color, Field, FieldKind, FieldValue, Property, Task};
use ui_kit::{
    Choice, Edits, LiveData, Mark, Pick, ViewContext, chip_button, date_picker, describe,
    folder_picker, importance_picker, person_picker, picker, status_picker,
};

use crate::change::{self, Change, Values, common};

pub fn submit(edits: &Edits, change: Option<Change>) {
    if let Some(change) = change {
        edits.submit(change.done, change.batch);
    }
}

/// The tasks as they are now. A picker can be open for a while, and dates and fields with several
/// values are stored as a whole, so that old ones would undo what a colleague changed.
fn current(tasks: &[Task], data: &LiveData) -> Vec<Task> {
    tasks.iter().map(|task| data.task(task.id).unwrap_or_else(|| task.clone())).collect()
}

/// `None` if the property is typed instead, or cannot be changed.
pub fn property(property: Property, tasks: Vec<Task>, cx: &ViewContext) -> Option<gtk::Popover> {
    let catalog = cx.data.catalog();
    let edits = cx.edits.clone();
    Some(match property {
        Property::Status => {
            let known = |task: &Task| Some(catalog.statuses.get(&task.status)?.workflow);
            let mut workflows: Vec<_> = tasks.iter().filter_map(known).collect();
            workflows.sort_unstable();
            workflows.dedup();
            let now = common(&tasks, |task| std::slice::from_ref(&task.status));
            let all = catalog.clone();
            status_picker(&catalog, &workflows, now, Pick::One, move |picked| {
                if let Some(status) = picked.first() {
                    submit(&edits, change::status(&tasks, *status, &all));
                }
            })
        }
        Property::Importance => {
            let now = common(&tasks, |task| std::slice::from_ref(&task.importance));
            importance_picker(now, Pick::One, move |picked| {
                if let Some(importance) = picked.first() {
                    submit(&edits, change::importance(&tasks, *importance));
                }
            })
        }
        Property::Assignees => {
            let now = common(&tasks, |task| &task.assignees);
            many(
                now.clone(),
                |on_pick| person_picker(&catalog, now, Pick::Many, on_pick),
                move |picked| submit(&edits, change::people(&tasks, picked)),
            )
        }
        Property::Folders => {
            let now = common(&tasks, |task| &task.folders);
            many(
                now.clone(),
                |on_pick| folder_picker(&catalog, now, Pick::Many, on_pick),
                move |picked| submit(&edits, change::folders(&tasks, picked)),
            )
        }
        Property::Start | Property::Due => {
            let date = |task: &Task| match property {
                Property::Start => task.schedule.start(),
                _ => task.schedule.due(),
            };
            let first = tasks.first().and_then(date);
            let same = first.filter(|_| tasks.iter().all(|task| date(task) == first));
            let clear = tasks.iter().any(|task| date(task).is_some());
            let (today, data) = (cx.data.clock().today(), cx.data.clone());
            date_picker(cx.data.clock(), same, clear, move |picked| {
                let tasks = current(&tasks, &data);
                submit(&edits, change::date(&tasks, property, picked, &catalog, today));
            })
        }
        Property::Field(id) => custom(catalog.fields.get(&id)?.clone(), tasks, cx)?,
        _ => return None,
    })
}

fn custom(field: Field, tasks: Vec<Task>, cx: &ViewContext) -> Option<gtk::Popover> {
    if tasks.iter().all(|task| change::is_unknown(task, field.id)) {
        return None;
    }
    let (edits, data) = (cx.edits.clone(), cx.data.clone());
    let catalog = cx.data.catalog();
    let value = |task: &Task| task.fields.get(&field.id).cloned();
    let first = tasks.first().and_then(value);
    let same = first.clone().filter(|_| tasks.iter().all(|task| value(task) == first));
    Some(match &field.kind {
        FieldKind::Dropdown { options, .. } => {
            let selected = match same {
                Some(FieldValue::Choice(value)) => vec![Some(value)],
                _ => Vec::new(),
            };
            let mut choices: Vec<_> = options
                .iter()
                .map(|o| Choice::new(Some(o.value.clone()), mark(o.color), &o.value))
                .collect();
            choices.push(Choice::new(None, Mark::None, "None"));
            let hint = format!("Find in {}", field.title);
            picker(&hint, choices, selected, Pick::One, move |picked| {
                if let Some(choice) = picked.first() {
                    let to = choice.clone().map(FieldValue::Choice);
                    submit(&edits, change::field(&tasks, &field, &to));
                }
            })
        }
        FieldKind::MultiSelect { options } => {
            let now = common(&tasks, |task| match task.fields.get(&field.id) {
                Some(FieldValue::Choices(values)) => values,
                _ => &[],
            });
            let choices = options
                .iter()
                .map(|o| Choice::new(o.value.clone(), mark(o.color), &o.value))
                .collect();
            let before = Values::Choices(now.clone());
            let hint = format!("Find in {}", field.title);
            many(
                now.clone(),
                |on_pick| picker(&hint, choices, now, Pick::Many, on_pick),
                move |picked| {
                    let (after, tasks) = (Values::Choices(picked.to_vec()), current(&tasks, &data));
                    submit(&edits, change::field_values(&tasks, &field, &before, &after));
                },
            )
        }
        FieldKind::Contacts => {
            let now = common(&tasks, |task| match task.fields.get(&field.id) {
                Some(FieldValue::Contacts(ids)) => ids,
                _ => &[],
            });
            let before = Values::People(now.clone());
            many(
                now.clone(),
                |on_pick| person_picker(&catalog, now, Pick::Many, on_pick),
                move |picked| {
                    let (after, tasks) = (Values::People(picked.to_vec()), current(&tasks, &data));
                    submit(&edits, change::field_values(&tasks, &field, &before, &after));
                },
            )
        }
        FieldKind::Date => {
            let date = match same {
                Some(FieldValue::Date(date)) => Some(date),
                _ => None,
            };
            let clear = tasks.iter().any(|task| task.fields.contains_key(&field.id));
            date_picker(cx.data.clock(), date, clear, move |picked| {
                let to = picked.map(FieldValue::Date);
                submit(&edits, change::field(&tasks, &field, &to));
            })
        }
        _ => return None,
    })
}

fn mark(color: Option<Color>) -> Mark {
    color.map_or(Mark::None, Mark::Status)
}

/// A picker for several values. Everything that was picked is one change when it closes, so it
/// takes one step to undo.
fn many<T: Clone + PartialEq + 'static>(
    before: Vec<T>,
    build: impl FnOnce(Box<dyn Fn(&[T])>) -> gtk::Popover,
    done: impl Fn(&[T]) + 'static,
) -> gtk::Popover {
    let picked = Rc::new(RefCell::new(before.clone()));
    let popover = build(Box::new({
        let picked = picked.clone();
        move |now| {
            picked.replace(now.to_vec());
        }
    }));
    popover.connect_closed(move |_| {
        let now = picked.borrow().clone();
        if now != before {
            done(&now);
        }
    });
    popover
}

/// Moves dates by a number of working days that is typed or clicked.
pub fn shift(tasks: Vec<Task>, cx: &ViewContext) -> gtk::Popover {
    let entry = gtk::Entry::builder().placeholder_text("3, -2 or 1w").build();
    describe::set_label(&entry, "Working days to move by");
    let hint = gtk::Label::builder()
        .label("Working days. A minus moves to earlier dates.")
        .xalign(0.0)
        .css_classes(["dimmed", "caption"])
        .build();
    let quick = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["date-picker"])
        .build();
    content.append(&entry);
    content.append(&hint);
    content.append(&quick);
    let popover =
        gtk::Popover::builder().child(&content).has_arrow(false).css_classes(["picker"]).build();
    let apply = {
        let (edits, data) = (cx.edits.clone(), cx.data.clone());
        let catalog = cx.data.catalog();
        let popover = popover.downgrade();
        Rc::new(move |days: i64| {
            if let Some(popover) = popover.upgrade() {
                popover.popdown();
            }
            submit(&edits, change::shift(&current(&tasks, &data), days, &catalog));
        })
    };
    entry.connect_changed(|entry| entry.remove_css_class("error"));
    entry.connect_activate({
        let apply = apply.clone();
        move |entry| match change::parse_shift(&entry.text()) {
            Some(days) => apply(days),
            None => entry.add_css_class("error"),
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
