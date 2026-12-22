//! Moving what depends on a moved task.

use std::collections::{HashMap, VecDeque};

use api::Id;
use api::wire::{self, DatesType, RelationType};

use crate::calendar::Edge;
use crate::write::Writer;

/// A move whose followers have not moved yet.
#[derive(Clone, Debug)]
pub(crate) struct Cascade {
    task: Id,
    old: wire::TaskDates,
    new: wire::TaskDates,
}

impl Writer<'_> {
    /// A task has moved. What comes after it moves now or later.
    pub(crate) fn moved(&mut self, id: &Id, old: &wire::TaskDates) {
        let Some(row) = self.world.tasks.get(id) else { return };
        let cascade = Cascade { task: id.clone(), old: old.clone(), new: row.dates.clone() };
        if self.quirks.cascade_delay.is_zero() {
            self.cascade(&cascade);
        } else {
            self.cascades.push(cascade);
        }
    }

    /// Moves everything after a task by as much working time as the task itself moved. Each task
    /// moves once, also if several paths lead to it.
    pub(crate) fn cascade(&mut self, Cascade { task: first, old, new }: &Cascade) {
        let mut waiting: HashMap<Id, usize> = HashMap::new();
        let mut open = vec![first.clone()];
        while let Some(id) = open.pop() {
            for (_, successor) in self.links_after(&id) {
                let count = waiting.entry(successor.clone()).or_default();
                *count += 1;
                if *count == 1 {
                    open.push(successor);
                }
            }
        }
        let mut shifts: HashMap<Id, i64> = HashMap::new();
        let mut ready = VecDeque::from([(first.clone(), old.clone(), new.clone())]);
        while let Some((id, old, new)) = ready.pop_front() {
            let Some(row) = self.world.tasks.get(&id) else { continue };
            let calendar = self.world.calendar(Some(row), self.quirks);
            for (relation, successor) in self.links_after(&id) {
                let anchor = |dates: &wire::TaskDates| match relation {
                    RelationType::StartToStart | RelationType::StartToFinish => dates.start,
                    _ => dates.due,
                };
                let shift = match (anchor(&old), anchor(&new)) {
                    (Some(old), Some(new)) => calendar.between(old, new),
                    _ => 0,
                };
                // The longest way wins, the first one if two are equally long. This also takes a
                // task back to where it was when the first one goes back.
                let longest = shifts.entry(successor.clone()).or_default();
                if shift.abs() > longest.abs() {
                    *longest = shift;
                }
                let left = waiting.entry(successor.clone()).or_default();
                *left = left.saturating_sub(1);
                if *left == 0 {
                    let shift = shifts.get(&successor).copied().unwrap_or_default();
                    let Some(row) = self.world.tasks.get(&successor) else { continue };
                    let before = row.dates.clone();
                    self.shift(&successor, shift);
                    let after = self.world.tasks.get(&successor).map(|row| row.dates.clone());
                    ready.push_back((successor, before, after.unwrap_or_default()));
                }
            }
        }
    }

    /// The tasks that directly wait for this one, in order of the links' creation.
    pub(crate) fn links_after(&self, id: &Id) -> Vec<(RelationType, Id)> {
        let row = self.world.tasks.get(id);
        row.into_iter()
            .flat_map(|row| &row.dependencies)
            .filter_map(|link| self.world.dependencies.get(link))
            .filter(|link| link.predecessor_id.as_ref() == Some(id))
            .filter_map(|link| Some((link.relation_type.clone()?, link.successor_id.clone()?)))
            .collect()
    }

    /// Moves one task by working time. It keeps its duration.
    fn shift(&mut self, id: &Id, by: i64) {
        let Some(row) = self.world.tasks.get(id).filter(|_| by != 0) else { return };
        if row.completed.is_some() && !self.quirks.completed_tasks_follow {
            return;
        }
        let calendar = self.world.calendar(Some(row), self.quirks);
        let mut dates = row.dates.clone();
        let moved = match (&row.dates.kind, row.dates.start, row.dates.due) {
            (Some(DatesType::Planned), Some(start), Some(due)) => {
                let work = calendar.between(start, due);
                calendar.shift(start, by, Edge::Start).and_then(|new_start| {
                    dates.start = Some(new_start);
                    // Without working time in it, for example on a Sunday, keep the plain length.
                    dates.due = if work == 0 {
                        new_start.checked_add(due.duration_since(start)).ok()
                    } else {
                        calendar.finish(new_start, work)
                    };
                    dates.due
                })
            }
            (Some(DatesType::Milestone), _, Some(due)) if self.quirks.milestones_follow => {
                dates.due = calendar.shift(due, by, Edge::End);
                dates.due
            }
            _ => None,
        };
        if moved.is_some() {
            self.rescheduled.insert(id.clone());
            self.edit(id, true, |row| row.dates = dates);
        }
    }

    /// Moves the later task of a link if its dates do not fit.
    pub(crate) fn make_fit(&mut self, link: &Id) {
        let Some(link) = self.world.dependencies.get(link).cloned() else { return };
        let end = |id: &Option<Id>| id.as_ref().and_then(|id| self.world.tasks.get(id));
        let (Some(first), Some(second)) = (end(&link.predecessor_id), end(&link.successor_id))
        else {
            return;
        };
        let (from, to, edge) = match link.relation_type {
            Some(RelationType::StartToStart) => {
                (first.dates.start, second.dates.start, Edge::Start)
            }
            Some(RelationType::FinishToFinish) => (first.dates.due, second.dates.due, Edge::End),
            Some(RelationType::StartToFinish) => (first.dates.start, second.dates.due, Edge::End),
            _ => (first.dates.due, second.dates.start, Edge::Start),
        };
        let (Some(from), Some(to)) = (from, to) else { return };
        let calendar = self.world.calendar(Some(second), self.quirks);
        let lag = link.lag_time.unwrap_or_default() * 60;
        let Some(earliest) = calendar.shift(from, lag, edge) else { return };
        let missing = calendar.between(to, earliest);
        if missing > 0 {
            let (id, old) = (second.id.clone(), second.dates.clone());
            self.shift(&id, missing);
            self.moved(&id, &old);
        }
    }
}
