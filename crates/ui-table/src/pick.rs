//! Pickers for one property of some tasks, opened from a cell or from the bar for many tasks.
//!
//! What was picked is compared with the tasks as they are then, not as they were when the picker
//! opened: a colleague may have been quicker.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use model::{Catalog, Color, Field, FieldKind, FieldValue, FolderId, Property, Task};
use ui_kit::change::{current, submit};
use ui_kit::{
    Choice, Mark, Pick, ViewContext, date_picker, folder_picker, importance_picker, person_picker,
    picker, status_picker,
};

use crate::change::{self, Values, common};
use crate::members::{Members, NEEDS_FOLDER};

/// `None` if the property is typed instead, or cannot be changed.
pub fn property(property: Property, tasks: Vec<Task>, cx: &ViewContext) -> Option<gtk::Popover> {
    let catalog = cx.data.catalog();
    let (edits, data) = (cx.edits.clone(), cx.data.clone());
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
                    submit(&edits, change::status(&current(&tasks, &data), *status, &all));
                }
            })
        }
        Property::Importance => {
            let now = common(&tasks, |task| std::slice::from_ref(&task.importance));
            importance_picker(now, Pick::One, move |picked| {
                if let Some(importance) = picked.first() {
                    submit(&edits, change::importance(&current(&tasks, &data), *importance));
                }
            })
        }
        Property::Assignees => {
            let now = common(&tasks, |task| &task.assignees);
            let shown = now.clone();
            many(
                now.clone(),
                |on_pick| person_picker(&catalog, now, Pick::Many, on_pick),
                move |picked| {
                    submit(&edits, change::people(&current(&tasks, &data), &shown, picked));
                },
            )
        }
        Property::Folders => {
            let now = common(&tasks, |task| &task.folders);
            let (shown, before) = (now.clone(), tasks.clone());
            many(
                now.clone(),
                |on_pick| {
                    folders(&catalog, now.clone(), move |picked| {
                        on_pick(picked);
                        let mut members = Members::folders(&before, &now);
                        members.pick(picked);
                        members.is_waiting(picked)
                    })
                },
                move |picked| {
                    submit(&edits, change::folders(&current(&tasks, &data), &shown, picked));
                },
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
            let today = cx.data.clock().today();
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
                    submit(&edits, change::field(&current(&tasks, &data), &field, &to));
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
                submit(&edits, change::field(&current(&tasks, &data), &field, &to));
            })
        }
        _ => return None,
    })
}

/// Folders for tasks that are in some already. `on_pick` tells whether a task has to stay where it
/// is until another folder is chosen, and then the picker says so.
pub fn folders(
    catalog: &Catalog,
    selected: Vec<FolderId>,
    on_pick: impl Fn(&[FolderId]) -> bool + 'static,
) -> gtk::Popover {
    let note = gtk::Label::builder()
        .label(NEEDS_FOLDER)
        .xalign(0.0)
        .wrap(true)
        .css_classes(["dimmed", "caption"])
        .margin_start(12)
        .margin_end(12)
        .margin_top(8)
        .margin_bottom(10)
        .accessible_role(gtk::AccessibleRole::Alert)
        .visible(false)
        .build();
    let popover = folder_picker(catalog, selected, Pick::Many, {
        let note = note.clone();
        move |picked| note.set_visible(on_pick(picked))
    });
    if let Some(list) = popover.child() {
        popover.set_child(gtk::Widget::NONE);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&list);
        content.append(&note);
        popover.set_child(Some(&content));
    }
    popover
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
