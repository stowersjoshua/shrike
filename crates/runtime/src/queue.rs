//! Work for a thread that does one thing after another.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

/// A queue with a fast lane. Adding never waits for the work itself, only for the moment in which
/// another thread adds or takes something.
#[derive(Debug)]
pub(crate) struct Queue<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
}

#[derive(Debug)]
struct State<T> {
    first: VecDeque<T>,
    rest: VecDeque<T>,
    closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    /// The user waits for it.
    First,
    Rest,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Taken<T> {
    Item(T),
    /// Nothing came in time.
    Nothing,
    /// Everything is done, and nothing more will come.
    Closed,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        let state = State { first: VecDeque::new(), rest: VecDeque::new(), closed: false };
        Self { state: Mutex::new(state), ready: Condvar::new() }
    }
}

impl<T> Queue<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops the item if the queue is closed.
    pub(crate) fn add(&self, lane: Lane, item: T) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        match lane {
            Lane::First => state.first.push_back(item),
            Lane::Rest => state.rest.push_back(item),
        }
        drop(state);
        self.ready.notify_one();
    }

    /// Waits for the next item, at most until then.
    pub(crate) fn take(&self, until: Option<Instant>) -> Taken<T> {
        let mut state = self.lock();
        loop {
            if let Some(item) = state.first.pop_front() {
                return Taken::Item(item);
            }
            if let Some(item) = state.rest.pop_front() {
                return Taken::Item(item);
            }
            if state.closed {
                return Taken::Closed;
            }
            state = match until {
                None => self.ready.wait(state).unwrap_or_else(PoisonError::into_inner),
                Some(until) => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Taken::Nothing;
                    }
                    let waited = self.ready.wait_timeout(state, left);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
            };
        }
    }

    /// Takes nothing more. What the user already asked for is still done.
    pub(crate) fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.rest.clear();
        drop(state);
        self.ready.notify_all();
    }

    /// Nobody is left to do the work. Whoever waits for it is told, because the items are dropped.
    pub(crate) fn abandon(&self) {
        self.close();
        self.lock().first.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_first_lane_goes_first_and_each_keeps_its_order() {
        let queue = Queue::default();
        for (lane, item) in [(Lane::Rest, 1), (Lane::First, 2), (Lane::Rest, 3), (Lane::First, 4)] {
            queue.add(lane, item);
        }
        let taken: Vec<_> = (0..4).map(|_| queue.take(None)).collect();
        assert_eq!(taken, [2, 4, 1, 3].map(Taken::Item));
        assert_eq!(queue.take(Some(Instant::now() + Duration::from_millis(5))), Taken::Nothing);
    }

    #[test]
    fn closing_finishes_what_the_user_asked_for() {
        let queue = Queue::default();
        queue.add(Lane::Rest, 1);
        queue.add(Lane::First, 2);
        queue.close();
        queue.add(Lane::First, 3);
        assert_eq!(queue.take(None), Taken::Item(2));
        assert_eq!(queue.take(None), Taken::Closed);
    }
}
