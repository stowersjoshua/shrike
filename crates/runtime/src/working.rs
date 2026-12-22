//! Work with files that has to end before the directories of an account can go.

use std::fmt;

use tokio::sync::watch::{Receiver, Sender, channel};

/// Counts what is going on, and tells it when to stop.
pub(crate) struct Working(Sender<bool>);

/// Something that is going on.
pub(crate) struct Shift(Receiver<bool>);

impl fmt::Debug for Working {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Working").field("going_on", &self.0.receiver_count()).finish()
    }
}

impl Default for Working {
    fn default() -> Self {
        Self(channel(false).0)
    }
}

impl Working {
    /// `None` if it is over. Keep the answer until the work is done.
    pub(crate) fn begin(&self) -> Option<Shift> {
        // In this order, so that `ended` waits for everybody who was not told that it is over.
        let shift = Shift(self.0.subscribe());
        let is_over = *shift.0.borrow();
        (!is_over).then_some(shift)
    }

    /// Nothing more begins, and what waits for [`Shift::over`] stops.
    pub(crate) fn stop(&self) {
        self.0.send_replace(true);
    }

    /// Waits until everything that began is done.
    pub(crate) async fn ended(&self) {
        self.0.closed().await;
    }
}

impl Shift {
    /// Waits until it is time to stop.
    pub(crate) async fn over(&mut self) {
        // An error means that nobody is left who could say so.
        let _ = self.0.wait_for(|is_over| *is_over).await;
    }

    /// Does the work, or gives up on it when it is time to stop.
    pub(crate) async fn until_over<T>(mut self, work: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            result = work => Some(result),
            () = self.over() => None,
        }
    }
}
