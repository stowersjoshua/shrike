//! Which tasks are selected, shared by all views so that switching views keeps it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use model::TaskId;

use crate::{Signal, Subscription};

/// The selected tasks and the cursor, the one that keys and the detail pane act on.
#[derive(Clone, Debug, Default)]
pub struct Selection {
    inner: Rc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    /// In the order they were selected.
    ids: RefCell<Vec<TaskId>>,
    cursor: Cell<Option<TaskId>>,
    changed: Signal<()>,
}

impl Selection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ids(&self) -> Vec<TaskId> {
        self.inner.ids.borrow().clone()
    }

    pub fn len(&self) -> usize {
        self.inner.ids.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.ids.borrow().is_empty()
    }

    pub fn contains(&self, id: TaskId) -> bool {
        self.inner.ids.borrow().contains(&id)
    }

    /// The task that keys act on. It is not always selected.
    pub fn cursor(&self) -> Option<TaskId> {
        self.inner.cursor.get()
    }

    /// Selects one task and moves the cursor there.
    pub fn select_only(&self, id: TaskId) {
        self.set(vec![id], Some(id));
    }

    /// Adds or removes one task and moves the cursor there.
    pub fn toggle(&self, id: TaskId) {
        let mut ids = self.ids();
        match ids.iter().position(|other| *other == id) {
            Some(at) => {
                ids.remove(at);
            }
            None => ids.push(id),
        }
        self.set(ids, Some(id));
    }

    pub fn clear(&self) {
        self.set(Vec::new(), None);
    }

    pub fn set(&self, ids: Vec<TaskId>, cursor: Option<TaskId>) {
        if *self.inner.ids.borrow() == ids && self.inner.cursor.get() == cursor {
            return;
        }
        self.inner.ids.replace(ids);
        self.inner.cursor.set(cursor);
        self.inner.changed.emit(&());
    }

    /// Forgets tasks that are gone.
    pub fn retain(&self, keep: impl Fn(TaskId) -> bool) {
        let ids = self.ids().into_iter().filter(|id| keep(*id)).collect();
        self.set(ids, self.cursor().filter(|id| keep(*id)));
    }

    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.inner.changed.connect(move |()| f())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listeners_hear_only_real_changes() {
        let selection = Selection::new();
        let calls = Rc::new(Cell::new(0));
        let _subscription = selection.on_change({
            let calls = calls.clone();
            move || calls.set(calls.get() + 1)
        });
        selection.select_only(TaskId(1));
        selection.select_only(TaskId(1));
        selection.toggle(TaskId(2));
        assert_eq!((calls.get(), selection.len(), selection.cursor()), (2, 2, Some(TaskId(2))));
        selection.retain(|id| id == TaskId(1));
        assert_eq!((selection.ids(), selection.cursor()), (vec![TaskId(1)], None));
    }
}
