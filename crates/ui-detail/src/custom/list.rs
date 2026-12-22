//! Fields with several choices, which Wrike only takes as a whole list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use model::{FieldId, FieldValue, TaskId};
use ui_kit::Chosen;

use super::Inner;

/// The task is neither in the pane nor in the view, which says nothing about its value.
struct Unknown;

impl Inner {
    /// Stores what is ticked in a picker for several values. Wrike only takes the whole list, so
    /// it is put together from the newest one each time: a colleague may have changed it since
    /// the picker opened with `shown`.
    pub(super) fn store_list<T: Clone + PartialEq + 'static>(
        self: &Rc<Self>,
        id: FieldId,
        task: TaskId,
        shown: &[T],
        value: fn(Vec<T>) -> FieldValue,
        list: fn(&FieldValue) -> Option<&Vec<T>>,
    ) -> impl Fn(&[T]) + 'static {
        let this = self.clone();
        let chosen = RefCell::new(Chosen::new(shown));
        // For when the pane shows another task by now and the view does not hold this one.
        let known = RefCell::new(shown.to_vec());
        let stored_before = Cell::new(false);
        move |picked| {
            let newest = match this.newest(task, id) {
                Err(Unknown) => known.borrow().clone(),
                Ok(None) => Vec::new(),
                Ok(Some(newest)) => match list(&newest) {
                    Some(list) => list.clone(),
                    // By now it has a format that is never written over.
                    None => return,
                },
            };
            let new = chosen.borrow_mut().pick(picked, &newest);
            // A colleague was quicker with the same choice. After the first click, the newest list
            // may still lack the click before.
            if new == newest && !stored_before.get() {
                return;
            }
            stored_before.set(true);
            known.replace(new.clone());
            this.set(id, Some(task), (!new.is_empty()).then(|| value(new)));
        }
    }

    /// The value as it is now, also if another task is shown by now.
    fn newest(&self, task: TaskId, field: FieldId) -> Result<Option<FieldValue>, Unknown> {
        match self.cx.detail().filter(|detail| detail.task.id == task) {
            Some(detail) => Ok(detail.task.fields.get(&field).cloned()),
            None => {
                let task = self.cx.data().task(task).ok_or(Unknown)?;
                Ok(task.fields.get(&field).cloned())
            }
        }
    }
}
