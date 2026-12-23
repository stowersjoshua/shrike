//! What the threads of a backend know together: the last status, the catalog, who listens.

use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use api::wire::{Attachment, AttachmentType};
use api::{Client, Id};
use async_channel::{Receiver, Sender, WeakReceiver};
use jiff::Timestamp;
use model::{Catalog, Changes, Event, SyncPhase, SyncStatus, TaskId};
use tokio::sync::watch;

/// More events than a view that is only slow leaves waiting.
const TOO_MANY: usize = 1000;

/// Every lock here is held only to copy or replace something, so the interface may take it.
pub(crate) struct Shared {
    catalog: Mutex<Arc<Catalog>>,
    status: Mutex<Parts>,
    attention: AtomicUsize,
    listeners: Mutex<Vec<Listener>>,
    /// `None` until there is a token.
    client: Mutex<Option<Client>>,
    closed: AtomicBool,
    /// The open task. The engine heard of it first.
    viewing: watch::Sender<Option<TaskId>>,
    /// Whether the engine waits for an answer that matters now.
    syncing: watch::Sender<bool>,
    /// Whether the connection costs money. `None` until somebody could have told.
    metered: watch::Sender<Option<bool>>,
    /// Attachments that another service keeps, as far as Wrike has listed them since the start.
    elsewhere: Mutex<HashSet<Id>>,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Without the catalog, which is full of names.
        f.debug_struct("Shared").field("status", &self.status()).finish_non_exhaustive()
    }
}

struct Listener {
    sender: Sender<Event>,
    /// Does not keep the channel open.
    receiver: WeakReceiver<Event>,
}

impl Listener {
    /// Whether anybody is still listening.
    fn tell(&self, event: &Event) -> bool {
        if self.sender.len() >= TOO_MANY {
            self.shorten();
        }
        // The channel has no limit, so sending fails only when the receiver is gone.
        self.sender.try_send(event.clone()).is_ok()
    }

    /// Replaces what waits by the few events that make a view load everything again. Otherwise one
    /// that never reads would fill the memory.
    fn shorten(&self) {
        let Some(waiting) = self.receiver.upgrade() else { return };
        let (mut catalog, mut changes, mut attention, mut sync) = (None, None, None, None);
        while let Ok(event) = waiting.try_recv() {
            match event {
                Event::CatalogChanged => catalog = Some(event),
                Event::Changed(Changes { generation, .. }) => {
                    changes =
                        Some(Event::Changed(Changes { generation, tasks: vec![], reset: true }));
                }
                Event::Attention(_) => attention = Some(event),
                Event::Sync(_) => sync = Some(event),
            }
        }
        for event in [catalog, changes, attention, sync].into_iter().flatten() {
            let _ = self.sender.try_send(event);
        }
    }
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

fn set<T: PartialEq>(place: &watch::Sender<T>, new: T) {
    place.send_if_modified(|now| {
        let is_new = *now != new;
        *now = new;
        is_new
    });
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
            viewing: watch::Sender::default(),
            syncing: watch::Sender::default(),
            metered: watch::Sender::default(),
            elsewhere: Mutex::default(),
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
        lock(&self.listeners).retain(|listener| listener.tell(event));
    }

    pub(crate) fn subscribe(&self) -> Receiver<Event> {
        let (sender, receiver) = async_channel::unbounded();
        lock(&self.listeners).push(Listener { sender, receiver: receiver.downgrade() });
        receiver
    }

    pub(crate) fn client(&self) -> Option<Client> {
        lock(&self.client).clone()
    }

    /// After closing there is none any more, because a client has the token.
    pub(crate) fn set_client(&self, client: Option<Client>) {
        let mut current = lock(&self.client);
        *current = client.filter(|_| !self.is_closed());
    }

    pub(crate) fn viewing(&self) -> watch::Receiver<Option<TaskId>> {
        self.viewing.subscribe()
    }

    pub(crate) fn set_viewing(&self, task: Option<TaskId>) {
        set(&self.viewing, task);
    }

    pub(crate) fn syncing(&self) -> watch::Receiver<bool> {
        self.syncing.subscribe()
    }

    pub(crate) fn set_syncing(&self, is_syncing: bool) {
        set(&self.syncing, is_syncing);
    }

    pub(crate) fn metered(&self) -> watch::Receiver<Option<bool>> {
        self.metered.subscribe()
    }

    pub(crate) fn set_metered(&self, is_metered: bool) {
        set(&self.metered, Some(is_metered));
    }

    /// Whether the content is not in Wrike, so that it cannot be downloaded.
    pub(crate) fn is_elsewhere(&self, attachment: &Id) -> bool {
        lock(&self.elsewhere).contains(attachment)
    }

    /// The database keeps no kinds, but Wrike lists the files whenever their task is opened.
    pub(crate) fn note_kinds(&self, files: &[Attachment]) {
        let is_elsewhere = |file: &&Attachment| {
            file.kind.as_ref().is_some_and(|kind| *kind != AttachmentType::Wrike)
        };
        lock(&self.elsewhere).extend(files.iter().filter(is_elsewhere).map(|file| file.id.clone()));
    }

    pub(crate) fn close(&self) {
        // Under the lock, so that a client that is being set does not slip through.
        let mut client = lock(&self.client);
        self.closed.store(true, Ordering::Relaxed);
        *client = None;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{Changes, TaskId};

    #[test]
    fn a_listener_that_never_reads_costs_little_and_can_still_catch_up() {
        let shared = Shared::new();
        let (forgotten, reader) = (shared.subscribe(), shared.subscribe());
        let mut read = 0;
        for number in 1..=20_000 {
            let tasks = vec![TaskId(1), TaskId(2)];
            let changes = Changes { generation: number, tasks, reset: false };
            shared.tell(&Event::Changed(changes));
            if number == 5 {
                shared.tell(&Event::CatalogChanged);
                shared.tell(&Event::Attention(3));
                read += 2;
            }
            shared.set_pending(usize::try_from(number).unwrap());
            read += 2;
            while reader.try_recv().is_ok() {
                read -= 1;
            }
        }
        assert_eq!(read, 0, "one that reads gets every event");
        assert!(forgotten.len() < 2_000, "{} events wait", forgotten.len());
        let events: Vec<_> = std::iter::from_fn(|| forgotten.try_recv().ok()).collect();
        assert!(matches!(
            &events[..3],
            [Event::CatalogChanged, Event::Changed(all), ..] if all.reset && all.tasks.is_empty()
        ));
        assert!(events.contains(&Event::Attention(3)));
        let generations = events.iter().filter_map(|event| match event {
            Event::Changed(changes) => Some(changes.generation),
            _ => None,
        });
        assert!(generations.is_sorted());
        assert_eq!(events.last(), Some(&Event::Sync(shared.status())));

        drop(forgotten);
        shared.tell(&Event::CatalogChanged);
        assert_eq!(lock(&shared.listeners).len(), 1);
    }

    #[test]
    fn no_client_with_its_token_is_kept_after_closing() {
        let client = || {
            let host = "http://127.0.0.1:9".parse().unwrap();
            Client::new(host, &api::Token::new("x"), api::Timeouts::default()).unwrap()
        };
        let shared = Shared::new();
        shared.set_client(Some(client()));
        shared.close();
        // The writer was just about to connect.
        shared.set_client(Some(client()));
        assert!(shared.client().is_none());
    }
}
