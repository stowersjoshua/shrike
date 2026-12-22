//! Drops on fields with several values that the data does not show yet.
//!
//! Wrike only takes the whole list of such a field. A second card of the same task can be dropped
//! before the first drop is in the newest list, and would write that one back without this.

use std::cell::RefCell;
use std::collections::HashMap;

use model::query::Key;
use model::{Catalog, ContactId, Edit, FieldId, FieldKind, FieldValue, Property, Task, TaskId};
use ui_kit::Chosen;

#[derive(Debug)]
enum List {
    Choices(Chosen<String>),
    People(Chosen<ContactId>),
}

#[derive(Debug)]
struct Drops {
    list: List,
    /// The column that each card was taken from, and where it went.
    went: Vec<(Key, Key)>,
    /// How many of them have no answer.
    open: usize,
}

type Place = (TaskId, FieldId);

#[derive(Debug, Default)]
pub struct Unanswered(RefCell<HashMap<Place, Drops>>);

fn choices(value: Option<&FieldValue>) -> &[String] {
    match value {
        Some(FieldValue::Choices(choices)) => choices,
        _ => &[],
    }
}

fn people(value: Option<&FieldValue>) -> &[ContactId] {
    match value {
        Some(FieldValue::Contacts(people)) => people,
        _ => &[],
    }
}

impl Unanswered {
    /// The newest known task as it will be after these drops.
    pub fn over(&self, mut task: Task) -> Task {
        for ((_, field), drops) in self.0.borrow().iter().filter(|((id, _), _)| *id == task.id) {
            let newest = task.fields.get(field);
            let (value, is_empty) = match &drops.list {
                List::Choices(chosen) => {
                    let list = chosen.over(choices(newest));
                    let is_empty = list.is_empty();
                    (FieldValue::Choices(list), is_empty)
                }
                List::People(chosen) => {
                    let list = chosen.over(people(newest));
                    let is_empty = list.is_empty();
                    (FieldValue::Contacts(list), is_empty)
                }
            };
            if is_empty {
                task.fields.remove(field);
            } else {
                task.fields.insert(*field, value);
            }
        }
        task
    }

    /// Where a card is by now that is still drawn in the column `from`.
    pub fn went(&self, task: TaskId, property: Property, from: &Key) -> Key {
        let Property::Field(field) = property else { return from.clone() };
        let all = self.0.borrow();
        let went = all.get(&(task, field)).map(|drops| drops.went.as_slice()).unwrap_or_default();
        let to = went.iter().find(|(left, _)| left == from).map(|(_, to)| to);
        to.unwrap_or(from).clone()
    }

    /// Remembers an edit that is about to be sent, and returns what to give to
    /// [`Self::answered`]. `newest` is the task without the drops from before, and `from` and `to`
    /// are the columns on screen.
    pub fn sent(
        &self,
        newest: &Task,
        edit: &Edit,
        (from, to): (&Key, &Key),
        catalog: &Catalog,
    ) -> Option<Place> {
        let Edit::SetField(task, field, value) = edit else { return None };
        let (old, new) = (newest.fields.get(field), value.as_ref());
        let empty = match catalog.fields.get(field)?.kind {
            FieldKind::MultiSelect { .. } => List::Choices(Chosen::new(choices(old))),
            FieldKind::Contacts => List::People(Chosen::new(people(old))),
            _ => return None,
        };
        let mut all = self.0.borrow_mut();
        let drops =
            all.entry((*task, *field)).or_insert(Drops { list: empty, went: Vec::new(), open: 0 });
        match &mut drops.list {
            List::Choices(chosen) => drop(chosen.pick(choices(new), choices(old))),
            List::People(chosen) => drop(chosen.pick(people(new), people(old))),
        }
        drops.went.retain(|(left, _)| left != from);
        drops.went.push((from.clone(), to.clone()));
        drops.open += 1;
        Some((*task, *field))
    }

    /// The data shows these by now, or they were not stored.
    pub fn answered(&self, places: &[Place]) {
        let mut all = self.0.borrow_mut();
        for place in places {
            if let Some(drops) = all.get_mut(place) {
                drops.open = drops.open.saturating_sub(1);
            }
        }
        all.retain(|_, drops| drops.open > 0);
    }
}
