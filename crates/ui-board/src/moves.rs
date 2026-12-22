//! Moving cards, by pointer or keyboard, as edits.

use std::collections::HashSet;

use model::query::Key;
use model::{Edit, EditBatch, Property, Sort, TaskId};
use ui_kit::format;

use crate::board::Board;
use crate::page::Place;
use crate::{change, chips, plan};

/// A card on its way. A task can have cards in several columns, so it matters which one it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Moving {
    pub id: TaskId,
    pub column: Key,
    pub lane: Option<Key>,
}

impl Board {
    /// The cards that move together with this one: all selected ones, if it is selected.
    pub fn moving_with(&self, (place, index): (Place, usize)) -> Vec<Moving> {
        let Some(page) = self.page() else { return Vec::new() };
        let card = |place: Place, id| {
            let column = page.column_key(place.column)?.clone();
            Some(Moving { id, column, lane: page.lane_key(place.lane).cloned() })
        };
        let Some(id) = page.cell(place).and_then(|cell| cell.id_at(index)) else {
            return Vec::new();
        };
        let Some(first) = card(place, id) else { return Vec::new() };
        let selected: HashSet<_> = self.shared.context.selection.ids().into_iter().collect();
        if !selected.contains(&id) {
            return vec![first];
        }
        let mut moving: Vec<Moving> = Vec::new();
        for lane in 0..page.lanes_len() {
            for column in 0..page.columns_len() {
                let place = Place { column, lane };
                let ids = page.cell(place).map(crate::cell::Cell::ids).unwrap_or_default();
                for id in ids.into_iter().filter(|id| selected.contains(id)) {
                    let Some(card) = card(place, id) else { continue };
                    match moving.iter_mut().find(|other| other.id == id) {
                        None => moving.push(card),
                        // Of several cards of a task, the one next to the pointer goes.
                        Some(other) if card.column == first.column => *other = card,
                        Some(_) => {}
                    }
                }
            }
        }
        moving
    }

    /// The edits that change the value of every card to that of the place, or the reason of the
    /// first one that cannot go there.
    fn value_edits(&self, moving: &[Moving], to: Place) -> Result<Vec<Edit>, String> {
        let (Some(page), Some(plan)) = (self.page(), self.plan()) else { return Ok(Vec::new()) };
        let data = &self.shared.context.data;
        let catalog = data.catalog();
        let mut edits = Vec::new();
        for card in moving {
            let Some(task) = data.task(card.id) else { continue };
            let mut set = |by: Property, from: &Key, to: &Key| {
                change::change(&task, by, from, to, plan.workflow, &catalog)
                    .map(|more| edits.extend(more))
            };
            if let Some(key) = page.column_key(to.column) {
                set(plan.by, &card.column, key)?;
            }
            if let (Some(by), Some(from), Some(key)) =
                (plan.lanes_by, &card.lane, page.lane_key(to.lane))
            {
                set(by, from, key)?;
            }
        }
        Ok(edits)
    }

    /// Why these cards cannot go there, if so.
    pub fn refusal(&self, moving: &[Moving], to: Place) -> Option<String> {
        self.value_edits(moving, to).err()
    }

    /// Whether the user decides the order, and if not, what does.
    pub fn sorted_by(&self) -> Option<String> {
        let context = &self.shared.context;
        match context.options.get().sort {
            Sort::Manual => None,
            Sort::By { property, .. } => {
                let name = chips::name(property, &context.data.catalog());
                Some(format!("Sorted by {name}, so cards have no order of their own"))
            }
        }
    }

    /// Edits that put the cards into the gap `index` of a cell.
    fn order_edits(&self, moving: &[Moving], to: Place, index: usize) -> Vec<Edit> {
        let Some(cards) = self.page().and_then(|page| Some(page.cell(to)?.ids())) else {
            return Vec::new();
        };
        let ids: Vec<TaskId> = moving.iter().map(|card| card.id).collect();
        let Some((mut anchor, mut side)) = plan::anchor(&cards, index, &ids) else {
            return Vec::new();
        };
        let mut edits = Vec::new();
        for task in ids {
            edits.push(Edit::MoveNextTo { task, anchor, side });
            (anchor, side) = (task, model::Side::Below);
        }
        edits
    }

    /// Whether dropping the cards there would change anything.
    pub fn moves_anything(&self, moving: &[Moving], to: Place, index: usize) -> bool {
        self.value_edits(moving, to).is_ok_and(|edits| !edits.is_empty())
            || !self.order_edits(moving, to, index).is_empty()
    }

    /// Moves the cards. Without an `index` they keep their place in the shared order.
    /// Returns whether anything changes.
    pub fn move_cards(&self, moving: &[Moving], to: Place, index: Option<usize>) -> bool {
        let (Some(page), Some(plan)) = (self.page(), self.plan()) else { return false };
        let Ok(mut edits) = self.value_edits(moving, to) else { return false };
        let elsewhere = !edits.is_empty();
        if let Some(index) = index {
            edits.extend(self.order_edits(moving, to, index));
        }
        if edits.is_empty() {
            return false;
        }
        let title = |by_lane: bool| {
            if by_lane {
                plan.lanes.get(to.lane)?.label.as_ref().map(|label| label.title.clone())
            } else {
                plan.columns.get(to.column).map(|column| column.label.title.clone())
            }
        };
        let other_column = page.column_key(to.column) != moving.first().map(|card| &card.column);
        let place = title(elsewhere && !other_column).unwrap_or_default();
        let what = match moving.len() {
            1 => String::new(),
            n => format!(" {}", format::count(n, "task")),
        };
        let (done, label) = if elsewhere {
            (format!("Moved{what} to {place}"), format!("Move{what} to {place}"))
        } else {
            (format!("Moved{what} within {place}"), format!("Move{what} within {place}"))
        };
        if let (Some(cursor), Some(key)) =
            (self.shared.cursor.borrow_mut().as_mut(), page.column_key(to.column))
            && moving.iter().any(|card| card.id == cursor.0)
        {
            cursor.1 = key.clone();
        }
        self.moved.borrow_mut().extend(moving.iter().map(|card| card.id));
        self.announce(&done);
        self.shared.context.edits.submit(done, EditBatch { label, edits });
        true
    }
}
