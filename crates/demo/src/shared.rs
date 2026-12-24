//! What all handles to a demo backend share, and what its subscribers hear.

use std::collections::HashMap;
use std::sync::Arc;

use async_channel::Sender;
use jiff::Timestamp;
use model::{
    BackendError, Catalog, Changes, Event, NewVersion, Scope, SyncPhase, SyncStatus, TaskId,
};

use crate::snapshots::Snapshots;
use crate::typos::Typos;
use crate::world::{Touched, World};

pub(crate) struct Shared {
    pub(crate) world: World,
    pub(crate) phase: SyncPhase,
    pub(crate) last_success: Timestamp,
    /// What subscribers were last told, to report only changes.
    pub(crate) told: (usize, usize),
    pub(crate) told_catalog: Arc<Catalog>,
    pub(crate) subscribers: Vec<Sender<Event>>,
    pub(crate) viewing: (Option<Scope>, Option<TaskId>),
    pub(crate) local: HashMap<String, String>,
    pub(crate) typos: Typos,
    pub(crate) snapshots: Snapshots,
    /// The latest version, and who waits for one other than the one they name.
    pub(crate) latest: Option<NewVersion>,
    pub(crate) waiting: Vec<(String, Sender<Result<NewVersion, BackendError>>)>,
}

impl Shared {
    pub(crate) fn connected(&self) -> bool {
        matches!(self.phase, SyncPhase::Idle | SyncPhase::Syncing { .. })
    }

    pub(crate) fn status(&self) -> SyncStatus {
        SyncStatus {
            phase: self.phase.clone(),
            last_success: Some(self.last_success),
            pending: self.world.pending(),
        }
    }

    /// Announces new content, then new counts, in one go so that events keep their order.
    pub(crate) fn changed(&mut self, touched: Touched) {
        if !Arc::ptr_eq(self.world.catalog(), &self.told_catalog) {
            self.told_catalog = Arc::clone(self.world.catalog());
            self.tell(&Event::CatalogChanged);
        }
        if !touched.is_empty() {
            self.world.generation += 1;
            let generation = self.world.generation;
            let tasks = touched.into_iter().collect();
            self.tell(&Event::Changed(Changes { generation, tasks, reset: false }));
        }
        let now = (self.world.pending(), self.world.attention().len());
        let before = std::mem::replace(&mut self.told, now);
        if before.0 != now.0 {
            let status = self.status();
            self.tell(&Event::Sync(status));
        }
        if before.1 != now.1 {
            self.tell(&Event::Attention(now.1));
        }
    }

    pub(crate) fn tell(&mut self, event: &Event) {
        // The channels have no limit, so sending fails only when the receiver is gone.
        self.subscribers.retain(|subscriber| subscriber.try_send(event.clone()).is_ok());
    }
}
