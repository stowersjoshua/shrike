//! Changing data: every edit goes through here, so that all of them can be undone.

use std::cell::RefCell;
use std::fmt;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use model::{Backend, Edit, EditBatch, TaskId, UndoToken};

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

/// What a step did, as shown in the toast, and how to revert it: the last token first.
#[derive(Clone, Debug)]
struct Step {
    done: String,
    tokens: Vec<UndoToken>,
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

    /// Like [`submit`](Self::submit), and returns the created tasks, or `None` if it failed.
    /// Keep what the user typed until this returns `Some`.
    ///
    /// The backend has the edits when this returns, not only when the answer is awaited: the
    /// window may be closing, and then nothing is awaited anymore.
    pub fn submit_and_wait(
        &self,
        done: String,
        batch: EditBatch,
    ) -> impl Future<Output = Option<Vec<TaskId>>> + use<> {
        let nothing: fn(&[TaskId]) -> Option<EditBatch> = |_| None;
        self.submit_and_then(done, batch, nothing)
    }

    /// Like [`submit_and_wait`](Self::submit_and_wait), with a second part that needs the ids of
    /// the created tasks. Both are one step to undo.
    pub fn submit_and_then<F: FnOnce(&[TaskId]) -> Option<EditBatch>>(
        &self,
        done: String,
        batch: EditBatch,
        then: F,
    ) -> impl Future<Output = Option<Vec<TaskId>>> + use<F> {
        // From here on, so that quitting right now waits for it.
        let saving = (!batch.edits.is_empty()).then(Saving::begin);
        let reply = (!batch.edits.is_empty()).then(|| self.inner.backend.submit(batch));
        let this = self.clone();
        async move {
            let (Some(reply), Some(saving)) = (reply, saving) else { return Some(Vec::new()) };
            let inner = &this.inner;
            let first = match reply.await {
                Ok(receipt) => receipt,
                Err(error) => {
                    inner.toasts.error(&format!("Not saved: {error}"));
                    saving.failed(&error.to_string());
                    return None;
                }
            };
            let mut tokens = vec![first.undo];
            let mut problem = None;
            if let Some(batch) = then(&first.created) {
                match inner.backend.submit(batch).await {
                    Ok(second) => tokens.push(second.undo),
                    Err(error) => problem = Some(error),
                }
            }
            match &problem {
                None => saving.done(),
                Some(error) => saving.failed(&error.to_string()),
            }
            push(&inner.undo, Step { done: done.clone(), tokens });
            inner.redo.borrow_mut().clear();
            inner.changed.emit(&());
            match problem {
                None => {
                    let again = this.clone();
                    inner.toasts.undo(&done, move || again.undo());
                }
                Some(error) => inner.toasts.error(&format!("{done}, but not all of it: {error}")),
            }
            Some(first.created)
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
        let Some(mut step) = step else { return };
        let this = self.clone();
        self.inner.toasts.dismiss_undo();
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            let (undo, redo) = (&this.inner.undo, &this.inner.redo);
            let (from, to, word) = match direction {
                Direction::Undo => (undo, redo, "Undone"),
                Direction::Redo => (redo, undo, "Done again"),
            };
            let mut tokens = Vec::new();
            let mut problem = None;
            while let Some(token) = step.tokens.pop() {
                match this.inner.backend.undo(token).await {
                    Ok(receipt) => tokens.push(receipt.undo),
                    Err(error) => {
                        // Not lost: it can be tried again.
                        step.tokens.push(token);
                        problem = Some(error);
                        break;
                    }
                }
            }
            if !tokens.is_empty() {
                push(to, Step { done: step.done.clone(), tokens });
            }
            match problem {
                None => this.inner.toasts.info(&format!("{word}: {}", step.done)),
                Some(error) => {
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
