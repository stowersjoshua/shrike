//! How many open tasks each folder has, kept current.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::glib;
use model::{FolderCounts, FolderId};

use crate::{LiveData, Signal, Subscription};

/// A sync can change tasks many times a second. The numbers follow no more often than this.
const ASK_AGAIN: Duration = Duration::from_millis(250);

/// The answer of [`model::Backend::folder_counts`], asked for again when tasks or folders change.
/// Nothing waits for it: until the first answer every folder has none.
#[derive(Debug)]
pub struct OpenCounts {
    data: LiveData,
    counts: RefCell<FolderCounts>,
    progress: Cell<Progress>,
    changed: Signal<()>,
    listening: RefCell<Vec<Subscription>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Progress {
    #[default]
    Idle,
    Asked,
    /// Something changed since then, so ask once more.
    Outdated,
}

impl OpenCounts {
    pub fn new(data: &LiveData) -> Rc<Self> {
        let this = Rc::new(Self {
            data: data.clone(),
            counts: RefCell::default(),
            progress: Cell::default(),
            changed: Signal::new(),
            listening: RefCell::default(),
        });
        let weak = Rc::downgrade(&this);
        let update = move || {
            if let Some(this) = weak.upgrade() {
                this.update();
            }
        };
        let on_catalog = data.on_catalog(update.clone());
        this.listening.replace(vec![on_catalog, data.on_any_task(move |_| update())]);
        this.update();
        this
    }

    pub fn of(&self, folder: FolderId) -> usize {
        self.counts.borrow().get(&folder).map_or(0, |count| *count as usize)
    }

    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.changed.connect(move |()| f())
    }

    fn update(self: &Rc<Self>) {
        if self.progress.get() == Progress::Idle {
            glib::spawn_future_local(Self::ask(Rc::downgrade(self)));
        } else {
            self.progress.set(Progress::Outdated);
        }
    }

    async fn ask(weak: Weak<Self>) {
        loop {
            let Some(this) = weak.upgrade() else { return };
            this.progress.set(Progress::Asked);
            let reply = this.data.backend().folder_counts();
            drop(this);
            let reply = reply.await;
            let Some(this) = weak.upgrade() else { return };
            match reply {
                Ok(counts) => {
                    if *this.counts.borrow() != counts {
                        this.counts.replace(counts);
                        this.changed.emit(&());
                    }
                }
                // The old numbers are closer to the truth than none.
                Err(error) => tracing::warn!(%error, "could not count the open tasks"),
            }
            if this.progress.get() == Progress::Asked {
                this.progress.set(Progress::Idle);
                return;
            }
            drop(this);
            glib::timeout_future(ASK_AGAIN).await;
        }
    }
}
