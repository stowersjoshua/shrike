//! The tasks on screen, kept current. Views read from here instead of asking the backend.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use gtk::glib;
use model::{Backend, Catalog, Event, Scope, SyncPhase, SyncStatus, Task, TaskId, TaskSet};

use crate::{Clock, Signal, Spelling, Subscription};

/// How long the start may take to find the token before that is worth a word.
const CONNECTING: Duration = Duration::from_secs(4);

/// The current scope's tasks, the catalog and the sync state, with signals for each.
///
/// It implements the pattern [`Backend`] describes, once for all views: subscribe, load, patch.
#[derive(Clone)]
pub struct LiveData {
    inner: Rc<Inner>,
}

struct Inner {
    backend: Arc<dyn Backend>,
    clock: Clock,
    spelling: Spelling,
    catalog: RefCell<Arc<Catalog>>,
    scope: Cell<Option<Scope>>,
    tasks: RefCell<Rc<TaskSet>>,
    index: RefCell<HashMap<TaskId, usize>>,
    load: RefCell<Load>,
    wanted: RefCell<Wanted>,
    working: Cell<bool>,
    sync: RefCell<SyncStatus>,
    attention: Cell<usize>,
    /// See [`LiveData::is_connecting`].
    connecting: Cell<bool>,
    on_tasks: Signal<TasksChange>,
    on_any_task: Signal<Vec<TaskId>>,
    on_catalog: Signal<()>,
    on_sync: Signal<()>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Load {
    /// Nothing to show yet. Local reads take milliseconds, so do not flash a spinner.
    Loading,
    Ready,
    Failed(String),
}

/// What happened to [`LiveData::tasks`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TasksChange {
    /// A different scope, or everything changed. Rebuild.
    Reset,
    /// These tasks changed, appeared or disappeared. Look each one up again.
    Patched(Vec<TaskId>),
}

#[derive(Debug, Default)]
struct Wanted {
    reset: bool,
    ids: BTreeSet<TaskId>,
}

impl LiveData {
    pub fn new(backend: Arc<dyn Backend>, clock: Clock) -> Self {
        // Subscribe first, so that no change can slip in between.
        let events = backend.subscribe();
        let catalog = backend.catalog();
        let sync = backend.sync_status();
        let problems = backend.attention();
        let inner = Rc::new(Inner {
            spelling: Spelling::new(backend.clone()),
            backend,
            clock,
            catalog: RefCell::new(catalog),
            scope: Cell::new(None),
            tasks: RefCell::default(),
            index: RefCell::default(),
            load: RefCell::new(Load::Loading),
            wanted: RefCell::default(),
            working: Cell::new(false),
            connecting: Cell::new(is_unknown(&sync)),
            sync: RefCell::new(sync),
            attention: Cell::new(0),
            on_tasks: Signal::new(),
            on_any_task: Signal::new(),
            on_catalog: Signal::new(),
            on_sync: Signal::new(),
        });
        let weak = Rc::downgrade(&inner);
        glib::spawn_future_local(async move {
            if let (Ok(problems), Some(inner)) = (problems.await, weak.upgrade()) {
                inner.handle(Event::Attention(problems.len()));
            }
            while let Ok(event) = events.recv().await {
                let Some(inner) = weak.upgrade() else { break };
                inner.handle(event);
            }
        });
        let this = Self { inner };
        if this.is_connecting() {
            let weak = Rc::downgrade(&this.inner);
            glib::timeout_add_local_once(CONNECTING, move || {
                if let Some(inner) = weak.upgrade()
                    && inner.connecting.take()
                {
                    inner.on_sync.emit(&());
                }
            });
        }
        this
    }

    pub fn backend(&self) -> &Arc<dyn Backend> {
        &self.inner.backend
    }

    pub fn clock(&self) -> &Clock {
        &self.inner.clock
    }

    /// Shared by all fields that show this data.
    pub fn spelling(&self) -> &Spelling {
        &self.inner.spelling
    }

    pub fn catalog(&self) -> Arc<Catalog> {
        self.inner.catalog.borrow().clone()
    }

    pub fn scope(&self) -> Option<Scope> {
        self.inner.scope.get()
    }

    /// All tasks of the scope, unsorted and unfiltered. Cheap to call and to keep.
    pub fn tasks(&self) -> Rc<TaskSet> {
        self.inner.tasks.borrow().clone()
    }

    pub fn task(&self, id: TaskId) -> Option<Task> {
        let at = *self.inner.index.borrow().get(&id)?;
        self.inner.tasks.borrow().tasks.get(at).cloned()
    }

    pub fn load(&self) -> Load {
        self.inner.load.borrow().clone()
    }

    pub fn sync(&self) -> SyncStatus {
        self.inner.sync.borrow().clone()
    }

    /// The application has just started and does not know yet how the sync is doing. A backend
    /// says that it is offline until the keyring has given the token, which is not worth telling
    /// anybody unless it takes long.
    pub fn is_connecting(&self) -> bool {
        self.inner.connecting.get()
    }

    /// Whether everything was loaded at least once. Until then an empty list means nothing.
    pub fn is_complete(&self) -> bool {
        self.inner.sync.borrow().last_success.is_some()
    }

    /// How many edits failed or conflict.
    pub fn attention(&self) -> usize {
        self.inner.attention.get()
    }

    /// Shows another scope. Listeners get a [`TasksChange::Reset`] when its tasks are there.
    pub fn set_scope(&self, scope: Scope) {
        if self.inner.scope.replace(Some(scope)) == Some(scope) {
            return;
        }
        self.inner.load.replace(Load::Loading);
        self.inner.tasks.replace(Rc::default());
        self.inner.index.borrow_mut().clear();
        self.inner.want(true, []);
    }

    /// Loads everything again, for a "Try again" button.
    pub fn reload(&self) {
        self.inner.want(true, []);
    }

    /// The tasks of the scope changed.
    pub fn on_tasks(&self, f: impl Fn(&TasksChange) + 'static) -> Subscription {
        self.inner.on_tasks.connect(f)
    }

    /// Any tasks changed, in this scope or not. An empty list means everything may have.
    pub fn on_any_task(&self, f: impl Fn(&Vec<TaskId>) + 'static) -> Subscription {
        self.inner.on_any_task.connect(f)
    }

    /// Folders, people, statuses or fields changed; names may differ now.
    pub fn on_catalog(&self, f: impl Fn() + 'static) -> Subscription {
        self.inner.on_catalog.connect(move |()| f())
    }

    /// The sync state or the number of problems changed.
    pub fn on_sync(&self, f: impl Fn() + 'static) -> Subscription {
        self.inner.on_sync.connect(move |()| f())
    }
}

fn is_unknown(status: &SyncStatus) -> bool {
    status.phase == SyncPhase::Offline && status.last_success.is_none()
}

impl Inner {
    fn handle(self: &Rc<Self>, event: Event) {
        match event {
            Event::Changed(changes) => {
                self.want(changes.reset, changes.tasks.iter().copied());
                self.on_any_task.emit(&if changes.reset { Vec::new() } else { changes.tasks });
            }
            Event::CatalogChanged => {
                self.catalog.replace(self.backend.catalog());
                self.on_catalog.emit(&());
            }
            Event::Sync(status) => {
                if !is_unknown(&status) {
                    self.connecting.set(false);
                }
                self.sync.replace(status);
                self.on_sync.emit(&());
            }
            Event::Attention(count) => {
                self.attention.set(count);
                self.on_sync.emit(&());
            }
        }
    }

    fn want(self: &Rc<Self>, reset: bool, ids: impl IntoIterator<Item = TaskId>) {
        {
            let mut wanted = self.wanted.borrow_mut();
            wanted.reset |= reset;
            wanted.ids.extend(ids);
        }
        if !self.working.replace(true) {
            glib::spawn_future_local(Self::work(Rc::downgrade(self)));
        }
    }

    /// Answers one request at a time, so that an older answer can never overwrite a newer one.
    async fn work(weak: Weak<Self>) {
        loop {
            let Some(this) = weak.upgrade() else { return };
            let wanted = this.wanted.take();
            let Some(scope) = this.scope.get() else {
                this.working.set(false);
                return;
            };
            if wanted.reset {
                let reply = this.backend.tasks(scope);
                drop(this);
                let reply = reply.await;
                let Some(this) = weak.upgrade() else { return };
                if this.scope.get() != Some(scope) {
                    continue;
                }
                match reply {
                    Ok(tasks) => {
                        this.tasks.replace(Rc::new(tasks));
                        this.index();
                        this.load.replace(Load::Ready);
                    }
                    Err(error) => {
                        this.load.replace(Load::Failed(error.to_string()));
                    }
                }
                this.on_tasks.emit(&TasksChange::Reset);
            } else if !wanted.ids.is_empty() {
                let ids: Vec<_> = wanted.ids.into_iter().collect();
                let reply = this.backend.patch(scope, ids.clone());
                drop(this);
                let reply = reply.await;
                let Some(this) = weak.upgrade() else { return };
                if this.scope.get() != Some(scope) {
                    continue;
                }
                match reply {
                    Ok(patch) => {
                        // Copies the tasks only if someone still holds the old ones.
                        Rc::make_mut(&mut this.tasks.borrow_mut()).apply(patch);
                        this.index();
                        this.on_tasks.emit(&TasksChange::Patched(ids));
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not read changed tasks, loading all");
                        this.wanted.borrow_mut().reset = true;
                    }
                }
            } else {
                this.working.set(false);
                return;
            }
        }
    }

    fn index(&self) {
        let index =
            self.tasks.borrow().tasks.iter().enumerate().map(|(at, t)| (t.id, at)).collect();
        self.index.replace(index);
    }
}

impl fmt::Debug for LiveData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveData")
            .field("scope", &self.inner.scope)
            .field("tasks", &self.inner.tasks.borrow().tasks.len())
            .field("load", &self.inner.load.borrow())
            .finish_non_exhaustive()
    }
}
