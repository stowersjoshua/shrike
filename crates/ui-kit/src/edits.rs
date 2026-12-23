//! Changing data: every edit goes through here, so that all of them can be undone.

use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use model::{Backend, BackendError, Edit, EditBatch, FolderId, TaskId, UndoToken};

use crate::{Saving, Signal, Subscription, Toasts};

/// More than anyone steps back through; older entries are forgotten.
const HISTORY: usize = 100;

/// Submits edits, tells the user and keeps the undo history.
#[derive(Clone)]
pub struct Edits {
    inner: Rc<Inner>,
}

struct Inner {
    backend: Arc<dyn Backend>,
    toasts: Toasts,
    undo: RefCell<Vec<Step>>,
    redo: RefCell<Vec<Step>>,
    changed: Signal<()>,
}

/// What a batch has made, in order. The ids can be used at once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Created {
    pub tasks: Vec<TaskId>,
    /// They may be in [`crate::LiveData::catalog`] only a moment later.
    pub folders: Vec<FolderId>,
}

/// What a step did, as shown in the toast, and how to revert it.
#[derive(Clone, Debug)]
struct Step {
    done: String,
    token: UndoToken,
}

#[derive(Clone, Copy, Debug)]
enum Direction {
    Undo,
    Redo,
}

impl Edits {
    pub fn new(backend: Arc<dyn Backend>, toasts: Toasts) -> Self {
        Self {
            inner: Rc::new(Inner {
                backend,
                toasts,
                undo: RefCell::default(),
                redo: RefCell::default(),
                changed: Signal::new(),
            }),
        }
    }

    /// Where it says what happened.
    pub fn toasts(&self) -> &Toasts {
        &self.inner.toasts
    }

    /// Submits edits and shows `done` with an Undo button, for example "Moved to In Review".
    /// The tasks on screen change through [`crate::LiveData`]; do not change them yourself.
    pub fn submit(&self, done: impl Into<String>, batch: EditBatch) {
        let stored = self.submit_and_wait(done.into(), batch);
        glib::spawn_future_local(async move {
            // The error is already on screen.
            let _shown = stored.await;
        });
    }

    /// [`submit`](Self::submit) for a single edit.
    pub fn submit_one(&self, done: impl Into<String>, edit: Edit) {
        let done = done.into();
        self.submit(done.clone(), EditBatch::one(done, edit));
    }

    /// Like [`submit`](Self::submit), and returns what was created, or `None` if it failed.
    /// Keep what the user typed until this returns `Some`.
    ///
    /// The backend has the edits when this returns, not only when the answer is awaited: the
    /// window may be closing, and then nothing is awaited anymore.
    pub fn submit_and_wait(
        &self,
        done: String,
        batch: EditBatch,
    ) -> impl Future<Output = Option<Created>> + use<> {
        // From here on, so that quitting right now waits for it.
        let saving = (!batch.edits.is_empty()).then(Saving::begin);
        let is_deletion = matches!(batch.edits[..], [Edit::DeleteFolder(_)]);
        let reply = (!batch.edits.is_empty()).then(|| self.inner.backend.submit(batch));
        let this = self.clone();
        async move {
            let (Some(reply), Some(saving)) = (reply, saving) else {
                return Some(Created::default());
            };
            let inner = &this.inner;
            let receipt = match reply.await {
                Ok(receipt) => receipt,
                Err(error) => {
                    inner.toasts.error(&match &error {
                        // It says what is still in the folder, and nothing was to be saved.
                        BackendError::Invalid(why) if is_deletion => why.clone(),
                        _ => format!("Not saved: {error}"),
                    });
                    saving.failed(&error.to_string());
                    return None;
                }
            };
            saving.done();
            push(&inner.undo, Step { done: done.clone(), token: receipt.undo });
            inner.redo.borrow_mut().clear();
            inner.changed.emit(&());
            let again = this.clone();
            inner.toasts.undo(&done, move || again.undo());
            Some(Created { tasks: receipt.created, folders: receipt.folders })
        }
    }

    /// What Ctrl+Z would revert.
    pub fn can_undo(&self) -> Option<String> {
        self.inner.undo.borrow().last().map(|step| step.done.clone())
    }

    pub fn can_redo(&self) -> Option<String> {
        self.inner.redo.borrow().last().map(|step| step.done.clone())
    }

    pub fn undo(&self) {
        let step = self.inner.undo.borrow_mut().pop();
        self.revert(step, Direction::Undo);
    }

    pub fn redo(&self) {
        let step = self.inner.redo.borrow_mut().pop();
        self.revert(step, Direction::Redo);
    }

    /// The undo history changed.
    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.inner.changed.connect(move |()| f())
    }

    fn revert(&self, step: Option<Step>, direction: Direction) {
        let Some(step) = step else { return };
        let this = self.clone();
        self.inner.toasts.dismiss_undo();
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            let (undo, redo) = (&this.inner.undo, &this.inner.redo);
            let (from, to, word) = match direction {
                Direction::Undo => (undo, redo, "Undone"),
                Direction::Redo => (redo, undo, "Done again"),
            };
            match this.inner.backend.undo(step.token).await {
                Ok(receipt) => {
                    this.inner.toasts.info(&format!("{word}: {}", step.done));
                    push(to, Step { done: step.done, token: receipt.undo });
                }
                Err(error) => {
                    // Not lost: it can be tried again.
                    this.inner.toasts.error(&format!("Could not undo: {error}"));
                    push(from, step);
                }
            }
            saving.done();
            this.inner.changed.emit(&());
        });
    }
}

fn push(stack: &RefCell<Vec<Step>>, step: Step) {
    let mut stack = stack.borrow_mut();
    if stack.len() == HISTORY {
        stack.remove(0);
    }
    stack.push(step);
}

impl fmt::Debug for Edits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Edits")
            .field("undo", &self.inner.undo.borrow().len())
            .field("redo", &self.inner.redo.borrow().len())
            .finish_non_exhaustive()
    }
}
