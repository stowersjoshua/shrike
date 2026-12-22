//! What all parts of the pane share: the task that is shown and the way to change it.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use jiff::Timestamp;
use jiff::civil::Date;
use model::{Backend, Catalog, Edit, EditBatch, StatusGroup, StatusId, TaskDetail, TaskId};
use ui_kit::{LiveData, ViewContext};

use crate::drafts::Drafts;

pub(crate) struct Cx {
    pub view: ViewContext,
    pub drafts: Drafts,
    task: Cell<Option<TaskId>>,
    detail: RefCell<Option<Rc<TaskDetail>>>,
}

impl Cx {
    pub(crate) fn new(view: ViewContext) -> Rc<Self> {
        let drafts = Drafts::new(&view.data);
        Rc::new(Self { view, drafts, task: Cell::new(None), detail: RefCell::default() })
    }

    pub(crate) fn data(&self) -> &LiveData {
        &self.view.data
    }

    pub(crate) fn backend(&self) -> &Arc<dyn Backend> {
        self.view.data.backend()
    }

    pub(crate) fn catalog(&self) -> Arc<Catalog> {
        self.view.data.catalog()
    }

    pub(crate) fn today(&self) -> Date {
        self.view.data.clock().today()
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.view.data.clock().timestamp()
    }

    /// The task on screen. Remember it when an editor opens: by the time the editor closes,
    /// another task may be shown.
    pub(crate) fn task(&self) -> Option<TaskId> {
        self.task.get()
    }

    pub(crate) fn detail(&self) -> Option<Rc<TaskDetail>> {
        self.detail.borrow().clone()
    }

    pub(crate) fn set_task(&self, task: Option<TaskId>) {
        self.task.set(task);
        self.detail.replace(None);
    }

    pub(crate) fn set_detail(&self, detail: Rc<TaskDetail>) {
        self.detail.replace(Some(detail));
    }

    /// Submits one edit. `done` is what the toast says.
    pub(crate) fn submit(&self, done: impl Into<String>, edit: Edit) {
        self.view.edits.submit_one(done, edit);
    }

    /// Submits one edit at once. The answer says whether it was stored; a refusal is already on
    /// screen.
    pub(crate) fn store(&self, done: &str, edit: Edit) -> impl Future<Output = bool> + use<> {
        let batch = EditBatch::one(done, edit);
        let stored = self.view.edits.submit_and_wait(done.to_owned(), batch);
        async move { stored.await.is_some() }
    }
}

/// What ticking off a task with this status sets: the first completed status of its workflow, or
/// the default one when the task is completed already.
pub(crate) fn toggled_status(catalog: &Catalog, status: StatusId) -> Option<StatusId> {
    let workflow = catalog.statuses.get(&status)?.workflow;
    if catalog.status_group(status) == StatusGroup::Completed {
        return catalog.default_status(Some(workflow));
    }
    let statuses = &catalog.workflows.get(&workflow)?.statuses;
    let mut statuses = statuses.iter().filter_map(|id| catalog.statuses.get(id));
    statuses.find(|s| s.group == StatusGroup::Completed && !s.hidden).map(|s| s.id)
}
