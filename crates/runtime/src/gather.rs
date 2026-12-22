//! Collects what the engine changes, so that views redraw once and not for every answer.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use model::{Catalog, Changes, Event, TaskId};
use store::ChangeSet;

use crate::shared::Shared;

/// Too short to notice.
const WAIT: Duration = Duration::from_millis(50);
/// For many changes, as in a first sync. Every view then loads everything again.
const LONG_WAIT: Duration = Duration::from_millis(500);
/// More changes than this are not worth looking at one by one.
const MANY: usize = 500;

#[derive(Debug, Default)]
pub(crate) struct Gathered {
    since: Option<Instant>,
    generation: u64,
    tasks: BTreeSet<TaskId>,
    reset: bool,
    catalog: bool,
    attention: Option<usize>,
    /// Changes may be missing, so that [`Self::renew`] is needed.
    has_gaps: bool,
}

impl Gathered {
    pub(crate) fn add(&mut self, changes: ChangeSet, shared: &Shared) {
        if let Some(pending) = changes.pending {
            shared.set_pending(pending);
        }
        let ChangeSet { tasks, catalog, attention, .. } = changes;
        self.generation = self.generation.max(tasks.generation);
        self.reset |= tasks.reset;
        self.tasks.extend(tasks.tasks);
        self.catalog |= catalog;
        self.attention = attention.or(self.attention);
        if self.tasks.len() > MANY {
            self.reset = true;
        }
        if !self.is_empty() {
            self.since.get_or_insert_with(Instant::now);
        }
    }

    /// Everything may be different.
    pub(crate) fn reset(&mut self) {
        (self.reset, self.catalog, self.has_gaps) = (true, true, true);
    }

    pub(crate) fn has_gaps(&self) -> bool {
        self.has_gaps
    }

    /// Fills the gaps with what is on disk now.
    pub(crate) fn renew(&mut self, generation: u64, attention: usize) {
        self.generation = self.generation.max(generation);
        self.attention = Some(attention);
        self.has_gaps = false;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tasks.is_empty() && !self.reset && !self.catalog && self.attention.is_none()
    }

    pub(crate) fn has_catalog(&self) -> bool {
        self.catalog
    }

    pub(crate) fn due(&self) -> Option<Instant> {
        Some(self.since? + if self.reset { LONG_WAIT } else { WAIT })
    }

    pub(crate) fn is_due(&self) -> bool {
        self.due().is_some_and(|due| due <= Instant::now())
    }

    /// Tells the listeners, the catalog first, because rows refer to it.
    pub(crate) fn publish(&mut self, shared: &Shared, catalog: Option<Arc<Catalog>>) {
        let all = std::mem::take(self);
        self.generation = all.generation;
        if let Some(catalog) = catalog {
            shared.set_catalog(catalog);
            shared.tell(&Event::CatalogChanged);
        }
        if all.reset || !all.tasks.is_empty() {
            let tasks = if all.reset { Vec::new() } else { all.tasks.into_iter().collect() };
            let changes = Changes { generation: all.generation, tasks, reset: all.reset };
            shared.tell(&Event::Changed(changes));
        }
        if let Some(count) = all.attention {
            shared.set_attention(count);
            shared.tell(&Event::Attention(count));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(generation: u64, tasks: impl IntoIterator<Item = i64>) -> ChangeSet {
        let tasks = tasks.into_iter().map(TaskId).collect();
        ChangeSet {
            tasks: Changes { generation, tasks, reset: false },
            catalog: false,
            attention: None,
            pending: None,
        }
    }

    #[test]
    fn many_small_changes_are_told_once() {
        let shared = Shared::new();
        let events = shared.subscribe();
        let mut gathered = Gathered::default();
        assert!(gathered.is_empty() && gathered.due().is_none());
        gathered.add(changes(3, [2, 1]), &shared);
        gathered.add(changes(4, [2, 5]), &shared);
        assert!(events.is_empty(), "not before it is published");
        gathered.publish(&shared, None);
        let tasks = [1, 2, 5].map(TaskId).to_vec();
        let expected = Event::Changed(Changes { generation: 4, tasks, reset: false });
        assert_eq!(events.try_recv().unwrap(), expected);
        assert!(events.is_empty() && gathered.is_empty());
    }

    #[test]
    fn very_many_changes_become_a_reset() {
        let shared = Shared::new();
        let events = shared.subscribe();
        let mut gathered = Gathered::default();
        gathered.add(changes(1, 0..400), &shared);
        gathered.add(changes(2, 300..700), &shared);
        gathered.publish(&shared, None);
        let expected = Event::Changed(Changes { generation: 2, tasks: vec![], reset: true });
        assert_eq!(events.try_recv().unwrap(), expected);
    }
}
