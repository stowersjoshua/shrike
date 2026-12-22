use std::cmp::Ordering;
use std::collections::HashMap;

use jiff::civil::{Date, DateTime};

use super::Context;
use crate::id_map::IdMap;
use crate::text::push_sort_key;
use crate::{
    Field, FieldKind, FieldOption, FieldValue, Importance, Property, Sort, StatusId, Task,
};

/// Sorts positions in `tasks`.
///
/// - Tasks without a value come last, in both directions.
/// - Tasks with the same value follow the manual order, and their ids if even that is equal. So
///   the result never depends on the order the tasks came in.
/// - Statuses follow the workflow, dropdown values the order of their options, importance goes
///   from high to low, and text ignores case and compares numbers by value.
pub fn sort(tasks: &[Task], indices: &mut [usize], sort: Sort, cx: &Context) {
    let Sort::By { property, descending } = sort else {
        return sort_manually(tasks, indices);
    };
    let mut keys = Keys::new(property, cx, indices.len());
    let mut entries: Vec<(SortKey, usize)> =
        indices.iter().map(|&i| (keys.key(&tasks[i]), i)).collect();
    entries.sort_unstable_by(|(a, _), (b, _)| match (a.kind, b.kind) {
        (Kind::Missing, _) | (_, Kind::Missing) => a.kind.cmp(&b.kind),
        _ if descending => keys.compare(b, a),
        _ => keys.compare(a, b),
    });
    // Looking at ranks only where values are equal is much quicker than sorting by them first.
    let mut done = 0;
    for equal in entries.chunk_by(|(a, _), (b, _)| keys.compare(a, b).is_eq()) {
        let part = &mut indices[done..done + equal.len()];
        for (slot, (_, i)) in part.iter_mut().zip(equal) {
            *slot = *i;
        }
        sort_manually(tasks, part);
        done += equal.len();
    }
}

/// The shared order: ranks from high to low as plain text, then by id.
fn sort_manually(tasks: &[Task], indices: &mut [usize]) {
    if indices.len() < 2 {
        return;
    }
    // Wrike's ranks have 24 characters, so they are usually decided without the text itself.
    let mut entries: Vec<([u128; 2], usize)> = indices
        .iter()
        .map(|&i| {
            let rank = tasks[i].rank.as_bytes();
            ([head(rank), head(rank.get(16..).unwrap_or_default())], i)
        })
        .collect();
    entries.sort_unstable_by(|&(a, i), &(b, j)| {
        b.cmp(&a)
            .then_with(|| tasks[j].rank.cmp(&tasks[i].rank))
            .then_with(|| tasks[i].id.cmp(&tasks[j].id))
    });
    for (slot, (_, i)) in indices.iter_mut().zip(entries) {
        *slot = i;
    }
}

/// The first 16 bytes as a number that compares like them. Shorter text is filled with zeros, so
/// equal numbers do not mean equal text.
fn head(text: &[u8]) -> u128 {
    match text.first_chunk::<16>() {
        Some(whole) => u128::from_be_bytes(*whole),
        None => {
            let mut filled = [0; 16];
            filled[..text.len()].copy_from_slice(text);
            u128::from_be_bytes(filled)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Kind {
    Number,
    Text,
    Missing,
}

/// The value of one task, reduced to something quick to compare.
#[derive(Clone, Copy, Debug)]
pub(super) struct SortKey {
    pub kind: Kind,
    /// The number, or the first 16 bytes of the text.
    head: u128,
    /// All of the text, as a range of `Keys::bytes`.
    from: usize,
    to: usize,
}

/// Makes the sort keys of one property.
#[derive(Debug)]
pub(super) struct Keys<'a> {
    property: Property,
    cx: Context<'a>,
    statuses: IdMap<StatusId, usize>,
    options: HashMap<&'a str, usize>,
    bytes: Vec<u8>,
    scratch: String,
}

impl<'a> Keys<'a> {
    pub fn new(property: Property, cx: &Context<'a>, expected: usize) -> Self {
        let statuses = match property {
            Property::Status => status_order(cx),
            _ => IdMap::default(),
        };
        let field = match property {
            Property::Field(id) => cx.catalog.fields.get(&id),
            _ => None,
        };
        let options = options_of(field).iter().enumerate().map(|(i, o)| (o.value.as_str(), i));
        Self {
            property,
            cx: *cx,
            statuses,
            options: options.collect(),
            bytes: Vec::with_capacity(expected.saturating_mul(16)),
            scratch: String::new(),
        }
    }

    pub fn compare(&self, a: &SortKey, b: &SortKey) -> Ordering {
        (a.kind, a.head)
            .cmp(&(b.kind, b.head))
            .then_with(|| self.bytes[a.from..a.to].cmp(&self.bytes[b.from..b.to]))
    }

    pub fn key(&mut self, task: &Task) -> SortKey {
        let cx = self.cx;
        let schedule = &task.schedule;
        match self.property {
            Property::Title => self.text([task.title.as_str()]),
            Property::Status => self.status(task.status),
            Property::Assignees => self.text(task.assignees.iter().map(|id| cx.person(*id))),
            Property::Start => match schedule {
                crate::Schedule::Planned { start, .. } => number(moment(*start)),
                _ => MISSING,
            },
            Property::Due => match schedule {
                crate::Schedule::Planned { due, .. } | crate::Schedule::Milestone { due } => {
                    number(moment(*due))
                }
                crate::Schedule::Backlog { .. } => MISSING,
            },
            Property::Duration => schedule.duration().map_or(MISSING, number),
            Property::Importance => importance(task.importance),
            Property::Folders => self.text(task.folders.iter().map(|id| cx.folder(*id))),
            Property::Author => self.text(task.author.map(|id| cx.person(id))),
            Property::Created => number(task.created.as_second()),
            Property::Updated => number(task.updated.as_second()),
            Property::Completed => task.completed.map_or(MISSING, |at| number(at.as_second())),
            Property::Field(field) => {
                task.fields.get(&field).map_or(MISSING, |value| self.field(value))
            }
        }
    }

    pub fn status(&self, id: StatusId) -> SortKey {
        self.statuses.get(&id).map_or(MISSING, |place| place_in_list(*place))
    }

    pub fn field(&mut self, value: &FieldValue) -> SortKey {
        let cx = self.cx;
        match value {
            FieldValue::Text(text) | FieldValue::Raw(text) => self.text([text.as_str()]),
            FieldValue::Number(text) => match text.trim().parse::<f64>() {
                Ok(value) if value.is_finite() => decimal(value),
                _ => self.text([text.as_str()]),
            },
            FieldValue::Date(date) => number(day(*date)),
            FieldValue::Duration(minutes) => number(*minutes),
            // A ticked box is what one looks for, so it goes first.
            FieldValue::Checkbox(on) => number(i64::from(!on)),
            FieldValue::Choice(choice) => self.choice(choice),
            FieldValue::Choices(choices) => match choices.as_slice() {
                [] => MISSING,
                [one] => self.choice(one),
                several => self.text(several.iter().map(String::as_str)),
            },
            FieldValue::Contacts(people) => self.text(people.iter().map(|id| cx.person(*id))),
        }
    }

    fn choice(&mut self, choice: &str) -> SortKey {
        match self.options.get(choice) {
            Some(place) => place_in_list(*place),
            None => self.text([choice]),
        }
    }

    pub fn text<'t>(&mut self, parts: impl IntoIterator<Item = &'t str>) -> SortKey {
        let from = self.bytes.len();
        for part in parts {
            if self.bytes.len() > from {
                // Lower than any letter, so "Ann, Zoe" comes before "Anna".
                self.bytes.push(1);
            }
            push_sort_key(part, &mut self.scratch, &mut self.bytes);
        }
        let text = &self.bytes[from..];
        if text.is_empty() {
            return MISSING;
        }
        SortKey { kind: Kind::Text, head: head(text), from, to: self.bytes.len() }
    }
}

pub(super) const MISSING: SortKey = SortKey { kind: Kind::Missing, head: 0, from: 0, to: 0 };

pub(super) fn number(value: i64) -> SortKey {
    // Shifted so that negative numbers sort below positive ones.
    let head = (i128::from(value) - i128::from(i64::MIN)).unsigned_abs();
    SortKey { kind: Kind::Number, head, from: 0, to: 0 }
}

pub(super) fn importance(level: Importance) -> SortKey {
    number(match level {
        Importance::High => 0,
        Importance::Normal => 1,
        Importance::Low => 2,
    })
}

fn place_in_list(place: usize) -> SortKey {
    number(i64::try_from(place).unwrap_or(i64::MAX))
}

fn decimal(value: f64) -> SortKey {
    // The bits of a float, read as an integer, are in order once negative ones are flipped.
    // Adding zero turns -0 into 0.
    let bits = (value + 0.0).to_bits().cast_signed();
    number(bits ^ (((bits >> 63).cast_unsigned()) >> 1).cast_signed())
}

fn day(date: Date) -> i64 {
    (i64::from(date.year()) * 12 + i64::from(date.month())) * 31 + i64::from(date.day())
}

fn moment(at: DateTime) -> i64 {
    let seconds = i64::from(at.hour()) * 3600 + i64::from(at.minute()) * 60;
    day(at.date()) * 86_400 + seconds + i64::from(at.second())
}

/// The place of every status: workflow by workflow, each in its own order.
fn status_order(cx: &Context) -> IdMap<StatusId, usize> {
    let mut workflows: Vec<_> = cx.catalog.workflows.values().collect();
    workflows.sort_unstable_by_key(|w| w.id);
    let ids = workflows.iter().flat_map(|w| w.statuses.iter().copied());
    ids.enumerate().map(|(place, id)| (id, place)).collect()
}

pub(super) fn options_of(field: Option<&Field>) -> &[FieldOption] {
    match field.map(|f| &f.kind) {
        Some(FieldKind::Dropdown { options, .. } | FieldKind::MultiSelect { options }) => options,
        _ => &[],
    }
}
