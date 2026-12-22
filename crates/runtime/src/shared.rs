//! What the threads of a backend know together: the last status, the catalog, who listens.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use api::Client;
use async_channel::{Receiver, Sender};
use jiff::Timestamp;
use model::{Catalog, Event, SyncPhase, SyncStatus};

/// Every lock here is held only to copy or replace something, so the interface may take it.
#[derive(Debug)]
pub(crate) struct Shared {
    catalog: Mutex<Arc<Catalog>>,
    status: Mutex<Parts>,
    attention: AtomicUsize,
    listeners: Mutex<Vec<Sender<Event>>>,
    /// `None` until there is a token.
    client: Mutex<Option<Client>>,
    closed: AtomicBool,
}

/// The status and where it comes from.
#[derive(Debug)]
struct Parts {
    phase: SyncPhase,
    /// Something is wrong here and not with Wrike or the network. Shown instead of the phase.
    trouble: Option<String>,
    last_success: Option<Timestamp>,
    pending: usize,
    told: Option<SyncStatus>,
}

impl Parts {
    fn status(&self) -> SyncStatus {
        let phase = match &self.trouble {
            Some(message) => SyncPhase::Failed { message: message.clone() },
            None => self.phase.clone(),
        };
        SyncStatus { phase, last_success: self.last_success, pending: self.pending }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            catalog: Mutex::default(),
            status: Mutex::new(Parts {
                phase: SyncPhase::Offline,
                trouble: None,
                last_success: None,
                pending: 0,
                told: None,
            }),
            attention: AtomicUsize::new(0),
            listeners: Mutex::default(),
            client: Mutex::default(),
            closed: AtomicBool::new(false),
        }
    }

    pub(crate) fn catalog(&self) -> Arc<Catalog> {
        lock(&self.catalog).clone()
    }

    pub(crate) fn set_catalog(&self, catalog: Arc<Catalog>) {
        *lock(&self.catalog) = catalog;
    }

    pub(crate) fn status(&self) -> SyncStatus {
        lock(&self.status).status()
    }

    pub(crate) fn attention(&self) -> usize {
        self.attention.load(Ordering::Relaxed)
    }

    pub(crate) fn set_attention(&self, count: usize) {
        self.attention.store(count, Ordering::Relaxed);
    }

    pub(crate) fn set_pending(&self, pending: usize) {
        self.change_status(|parts| parts.pending = pending);
    }

    pub(crate) fn set_phase(&self, phase: SyncPhase, last_success: Option<Timestamp>) {
        self.change_status(|parts| {
            parts.phase = phase;
            parts.last_success = last_success.or(parts.last_success);
        });
    }

    pub(crate) fn set_trouble(&self, trouble: Option<String>) {
        self.change_status(|parts| parts.trouble = trouble);
    }

    /// Tells the listeners only if something is different from what they were told last.
    fn change_status(&self, change: impl FnOnce(&mut Parts)) {
        let mut parts = lock(&self.status);
        change(&mut parts);
        let status = parts.status();
        if parts.told.as_ref() != Some(&status) {
            parts.told = Some(status.clone());
            // Still under the lock, so that nobody gets an older status last.
            self.tell(&Event::Sync(status));
        }
    }

    pub(crate) fn tell(&self, event: &Event) {
        // The channels have no limit, so sending fails only when the receiver is gone.
        lock(&self.listeners).retain(|listener| listener.try_send(event.clone()).is_ok());
    }

    pub(crate) fn subscribe(&self) -> Receiver<Event> {
        let (sender, receiver) = async_channel::unbounded();
        lock(&self.listeners).push(sender);
        receiver
    }

    pub(crate) fn client(&self) -> Option<Client> {
        lock(&self.client).clone()
    }

    pub(crate) fn set_client(&self, client: Option<Client>) {
        *lock(&self.client) = client;
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.set_client(None);
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}
