//! Moving cards, by pointer or keyboard, as edits.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gtk::glib;
use model::query::Key;
use model::{Edit, EditBatch, Property, Sort, TaskId};
use ui_kit::format;

use crate::board::Board;
use crate::page::{Place, Spot};
use crate::{change, chips, plan};

/// If the data has not answered by then, the edit failed and the card is where it was.
pub const SETTLE: Duration = Duration::from_millis(300);
/// More steps than this are not kept while an edit is on its way.
const MAX_WAITING: usize = 8;

/// A card on its way. A task can have several cards, so it matters which one it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Moving {
    pub id: TaskId,
    pub from: Spot,
}

/// A changed value, and the columns or lanes on screen that it is about.
struct Step {
    edit: Edit,
    from: Key,
    to: Key,
}

/// Where cards go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Goal {
    pub column: usize,
    /// `None` if every card stays in its own lane.
    pub lane: Option<usize>,
}

impl From<Place> for Goal {
    fn from(place: Place) -> Self {
        Self { column: place.column, lane: Some(place.lane) }
    }
}

impl Board {
    /// The cards that move together with this one: all selected ones, if it is selected.
    pub fn moving_with(&self, (place, index): (Place, usize)) -> Vec<Moving> {
        let Some(page) = self.page() else { return Vec::new() };
        let id = page.cell(place).and_then(|cell| cell.id_at(index));
        let Some((id, spot)) = id.zip(page.spot(place)) else { return Vec::new() };
        let selected: HashSet<_> = self.shared.context.selection.ids().into_iter().collect();
        if !selected.contains(&id) {
            return vec![Moving { id, from: spot }];
        }
        // Of several cards of a task, the one goes that is most like the one under the pointer.
        let likeness = |other: &Spot| {
            usize::from(other.column == spot.column) + usize::from(other.lane == spot.lane)
        };
        let mut moving: Vec<Moving> = Vec::new();
        let mut known: HashMap<TaskId, usize> = HashMap::new();
        for lane in 0..page.lanes_len() {
            for column in 0..page.columns_len() {
                let place = Place { column, lane };
                let ids = page.cell(place).map(crate::cell::Cell::ids).unwrap_or_default();
                for id in ids.into_iter().filter(|id| selected.contains(id)) {
                    let Some(from) = page.spot(place) else { continue };
                    match known.entry(id) {
                        Entry::Vacant(entry) => {
                            entry.insert(moving.len());
                            moving.push(Moving { id, from });
                        }
                        Entry::Occupied(entry) => {
                            let other = &mut moving[*entry.get()];
                            if likeness(&from) > likeness(&other.from) {
                                other.from = from;
                            }
                        }
                    }
                }
            }
        }
        moving
    }

    /// The edits that change the value of every card to that of the place, or the reason of the
    /// first one that cannot go there.
    pub fn value_edits(&self, moving: &[Moving], to: Goal) -> Result<Vec<Edit>, String> {
        Ok(self.steps(moving, to)?.into_iter().map(|step| step.edit).collect())
    }

    fn steps(&self, moving: &[Moving], to: Goal) -> Result<Vec<Step>, String> {
        let (Some(page), Some(plan)) = (self.page(), self.plan()) else { return Ok(Vec::new()) };
        let data = &self.shared.context.data;
        let catalog = data.catalog();
        let mut steps = Vec::new();
        for card in moving {
            let Some(task) = data.task(card.id) else { continue };
            let task = self.unanswered.over(task);
            let mut set = |by: Property, from: &Key, to: &Key| {
                let now = self.unanswered.went(task.id, by, from);
                let edits = change::change(&task, by, &now, to, plan.workflow, &catalog)?;
                let step = |edit| Step { edit, from: from.clone(), to: to.clone() };
                steps.extend(edits.into_iter().map(step));
                Ok::<_, String>(())
            };
            if let Some(key) = page.column_key(to.column) {
                set(plan.by, &card.from.column, key)?;
            }
            let lane = to.lane.and_then(|lane| page.lane_key(lane));
            if let (Some(by), Some(from), Some(key)) = (plan.lanes_by, &card.from.lane, lane) {
                set(by, from, key)?;
            }
        }
        Ok(steps)
    }

    /// Why these cards cannot go there, if so.
    pub fn refusal(&self, moving: &[Moving], to: Goal) -> Option<String> {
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

    /// Edits that put the cards into the gap `index` of a cell. None if they are in this order by
    /// themselves: the order is shared, and moving them would also change it for everybody else.
    pub fn order_edits(&self, moving: &[Moving], to: Place, index: usize) -> Vec<Edit> {
        let Some(cards) = self.page().and_then(|page| Some(page.cell(to)?.ids())) else {
            return Vec::new();
        };
        // The board holds still during a drag, so it may show tasks that were deleted since.
        let data = &self.shared.context.data;
        let exists = |id: &TaskId| data.task(*id).is_some();
        let index = cards.iter().take(index).filter(|id| exists(id)).count();
        let cards: Vec<TaskId> = cards.into_iter().filter(exists).collect();
        let ids: Vec<TaskId> = moving.iter().map(|card| card.id).filter(exists).collect();
        let Some((mut anchor, mut side)) = plan::anchor(&cards, index, &ids) else {
            return Vec::new();
        };
        let after = plan::arranged(&cards, index, &ids);
        let ranks: Vec<String> = after.iter().filter_map(|id| Some(data.task(*id)?.rank)).collect();
        if ranks.is_sorted_by(|above, below| above > below) {
            return Vec::new();
        }
        let mut edits = Vec::new();
        for task in ids {
            edits.push(Edit::MoveNextTo { task, anchor, side });
            (anchor, side) = (task, model::Side::Below);
        }
        edits
    }

    /// Moves the cards. Without an `index` they keep their place in the shared order.
    /// Returns whether anything changes.
    pub fn move_cards(&self, moving: &[Moving], to: Goal, index: Option<usize>) -> bool {
        let (Some(page), Some(plan)) = (self.page(), self.plan()) else { return false };
        let Ok(steps) = self.steps(moving, to) else { return false };
        let mut edits: Vec<Edit> = steps.iter().map(|step| step.edit.clone()).collect();
        let elsewhere = !edits.is_empty();
        if let (Some(index), Some(lane)) = (index, to.lane) {
            edits.extend(self.order_edits(moving, Place { column: to.column, lane }, index));
        }
        let Some(column) = page.column_key(to.column).filter(|_| !edits.is_empty()) else {
            return false;
        };
        let same_column = moving.iter().all(|card| card.from.column == *column);
        let lane = to.lane.and_then(|lane| plan.lanes.get(lane)?.label.as_ref());
        let title = lane
            .filter(|_| elsewhere && same_column)
            .or_else(|| plan.columns.get(to.column).map(|column| &column.label));
        let place = title.map(|label| label.title.as_str()).unwrap_or_default();
        let what = match moving.len() {
            1 => String::new(),
            n => format!(" {}", format::count(n, "task")),
        };
        let way = if elsewhere { "to" } else { "within" };
        let (done, label) =
            (format!("Moved{what} {way} {place}"), format!("Move{what} {way} {place}"));
        if let Some(cursor) = self.shared.cursor.borrow_mut().as_mut()
            && let Some(card) = moving.iter().find(|card| card.id == cursor.0)
        {
            let lane = match to.lane {
                Some(lane) => page.lane_key(lane).cloned(),
                None => card.from.lane.clone(),
            };
            cursor.1 = Spot { column: column.clone(), lane };
        }
        self.moved.borrow_mut().extend(moving.iter().map(|card| card.id));
        self.announce(&done);
        self.unsettled.set(true);
        self.send(done, EditBatch { label, edits }, &steps);
        true
    }

    /// Stores a move, and keeps it in mind until the data shows it.
    fn send(&self, done: String, batch: EditBatch, steps: &[Step]) {
        let data = &self.shared.context.data;
        let catalog = data.catalog();
        let sent = steps.iter().filter_map(|step| {
            let newest = data.task(step.edit.task()?)?;
            self.unanswered.sent(&newest, &step.edit, (&step.from, &step.to), &catalog)
        });
        let places: Vec<_> = sent.collect();
        let stored = self.shared.context.edits.submit_and_wait(done, batch);
        let weak = self.this.clone();
        glib::spawn_future_local(async move {
            // An error is on screen already, and nothing of it will be in the data.
            if stored.await.is_some() && !places.is_empty() {
                // The changed tasks are read after the answer.
                glib::timeout_future(SETTLE).await;
            }
            if let Some(board) = weak.upgrade() {
                board.unanswered.answered(&places);
            }
        });
    }

    /// Runs a step of the keyboard, or keeps it until the board shows the one before. Two quick
    /// steps would otherwise both begin where the card was.
    pub fn in_turn(&self, step: fn(&Self)) {
        if !self.unsettled.get() {
            step(self);
        } else if self.waiting.borrow().len() < MAX_WAITING {
            let first = self.waiting.borrow().is_empty();
            self.waiting.borrow_mut().push_back(step);
            if first {
                // Nothing comes if the edit could not be stored.
                glib::timeout_add_local_once(SETTLE, self.call(Self::settled));
            }
        }
    }

    /// The board shows the last move now.
    pub fn settled(&self) {
        self.unsettled.set(false);
        let next = self.waiting.borrow_mut().pop_front();
        if let Some(step) = next {
            step(self);
        }
    }
}
