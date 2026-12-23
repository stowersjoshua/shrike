//! Downloads that take a while, so that people can see how far they are and give them up.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use model::{AttachmentId, DownloadProgress};

use crate::timer::Timer;

/// Files up to this size arrive at once, as if they had been fetched ahead.
const SMALL: u64 = 2_000_000;
const BYTES_PER_SECOND: u64 = 4_000_000;
const STEP: Duration = Duration::from_millis(100);
/// The largest file of the demo would take eight minutes.
const MOST_STEPS: u64 = 60;

#[derive(Default)]
pub(crate) struct Downloads(Mutex<HashMap<AttachmentId, Download>>);

struct Download {
    now: DownloadProgress,
    listeners: Vec<Sender<DownloadProgress>>,
}

impl Downloads {
    /// Runs `is_wanted` before each step and `arrived` at the end. Without the first, or if a file
    /// is small, there is nothing to wait for and this returns false.
    pub(crate) fn begin(
        self: &Arc<Self>,
        timer: &Arc<Timer>,
        id: AttachmentId,
        size: u64,
        is_wanted: impl Fn() -> bool + Send + 'static,
        arrived: impl FnOnce() + Send + 'static,
    ) -> bool {
        if size <= SMALL {
            return false;
        }
        let steps = (size * 10 / BYTES_PER_SECOND).clamp(5, MOST_STEPS);
        let now = DownloadProgress { done: 0, total: Some(size) };
        self.lock().insert(id, Download { now, listeners: Vec::new() });
        self.step(timer, id, (1, steps), is_wanted, arrived);
        true
    }

    fn step(
        self: &Arc<Self>,
        timer: &Arc<Timer>,
        id: AttachmentId,
        (step, steps): (u64, u64),
        is_wanted: impl Fn() -> bool + Send + 'static,
        arrived: impl FnOnce() + Send + 'static,
    ) {
        let (this, next) = (Arc::downgrade(self), Arc::downgrade(timer));
        timer.after(STEP, move || {
            let (Some(this), Some(timer)) = (this.upgrade(), next.upgrade()) else { return };
            if step == steps || !is_wanted() {
                this.lock().remove(&id);
                return arrived();
            }
            if let Some(download) = this.lock().get_mut(&id) {
                download.now.done = download.now.total.unwrap_or(0) / steps * step;
                let now = download.now;
                download.listeners.retain(|listener| listener.force_send(now).is_ok());
            }
            this.step(&timer, id, (step + 1, steps), is_wanted, arrived);
        });
    }

    pub(crate) fn follow(&self, id: AttachmentId) -> Receiver<DownloadProgress> {
        let (sender, receiver) = async_channel::bounded(1);
        if let Some(download) = self.lock().get_mut(&id)
            && sender.force_send(download.now).is_ok()
        {
            download.listeners.push(sender);
        }
        receiver
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<AttachmentId, Download>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
