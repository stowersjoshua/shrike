use std::collections::HashMap;

use api::{Id, wire};

/// Something with an id of its own.
pub(crate) trait Row {
    fn id(&self) -> &Id;
}

macro_rules! rows {
    ($($type:ty),*) => { $(impl Row for $type { fn id(&self) -> &Id { &self.id } })* };
}

rows!(
    wire::Contact,
    wire::CustomField,
    wire::CustomItemType,
    wire::Space,
    wire::Dependency,
    wire::Comment,
    wire::Approval,
    wire::Timelog,
    wire::TimelogCategory,
    wire::WorkSchedule,
    wire::UserExclusion
);

/// Rows in order of creation, found by id.
///
/// The map is never iterated, so its random order cannot reach an answer. The place of a row never
/// changes, which lets list queries keep notes per row in a plain vector.
#[derive(Clone, Debug)]
pub(crate) struct Table<T> {
    rows: Vec<Option<T>>,
    index: HashMap<Id, usize>,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self { rows: Vec::new(), index: HashMap::new() }
    }
}

impl<T: PartialEq> PartialEq for Table<T> {
    fn eq(&self, other: &Self) -> bool {
        self.rows == other.rows
    }
}

impl<T: Row> Table<T> {
    pub fn insert(&mut self, row: T) {
        self.index.insert(row.id().clone(), self.rows.len());
        self.rows.push(Some(row));
    }

    /// The number of places, including those of removed rows.
    pub fn places(&self) -> usize {
        self.rows.len()
    }

    pub fn place(&self, id: &Id) -> Option<usize> {
        self.index.get(id).copied()
    }

    pub fn at(&self, place: usize) -> Option<&T> {
        self.rows.get(place)?.as_ref()
    }

    pub fn get(&self, id: &Id) -> Option<&T> {
        self.at(self.place(id)?)
    }

    pub fn get_mut(&mut self, id: &Id) -> Option<&mut T> {
        let place = self.place(id)?;
        self.rows.get_mut(place)?.as_mut()
    }

    pub fn contains(&self, id: &Id) -> bool {
        self.index.contains_key(id)
    }

    pub fn remove(&mut self, id: &Id) -> Option<T> {
        let place = self.index.remove(id)?;
        self.rows.get_mut(place)?.take()
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> {
        self.rows.iter().flatten()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.rows.iter_mut().flatten()
    }
}
