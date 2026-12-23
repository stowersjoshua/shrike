//! When to try again what did not work.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// Twice as long after each try that fails again.
const FIRST_WAIT: Duration = Duration::from_secs(20);
const LONGEST_WAIT: Duration = Duration::from_mins(10);

#[derive(Debug)]
pub(super) struct Retry {
    is_connected: Cell<bool>,
    wait: Cell<Duration>,
    /// Set while something is missing that another try can bring.
    next: Cell<Option<Instant>>,
}

impl Retry {
    pub(super) fn new(is_connected: bool) -> Self {
        Self {
            is_connected: Cell::new(is_connected),
            wait: Cell::new(FIRST_WAIT),
            next: Cell::default(),
        }
    }

    pub(super) fn failed(&self, now: Instant) {
        if self.next.get().is_none() {
            self.next.set(Some(now + self.wait.get()));
        }
    }

    pub(super) fn succeeded(&self) {
        self.wait.set(FIRST_WAIT);
    }

    /// Everything is asked for again, for whatever reason.
    pub(super) fn begin(&self) {
        self.next.set(None);
    }

    /// The state of the connection was told. Says whether to try again now.
    pub(super) fn is_time(&self, is_connected: bool, now: Instant) -> bool {
        let was_connected = self.is_connected.replace(is_connected);
        let is_back = is_connected && !was_connected;
        let Some(next) = self.next.get().filter(|_| is_connected) else { return false };
        if is_back {
            self.wait.set(FIRST_WAIT);
        } else if now >= next {
            self.wait.set((self.wait.get() * 2).min(LONGEST_WAIT));
        }
        is_back || now >= next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tries until `end`, as news from the sync every 5 seconds allow. Returns when.
    fn tries(retry: &Retry, start: Instant, end: u64) -> Vec<u64> {
        let mut tries = Vec::new();
        for second in (0..end).step_by(5) {
            let now = start + Duration::from_secs(second);
            if retry.is_time(true, now) {
                tries.push(second);
                retry.begin();
                retry.failed(now);
            }
        }
        tries
    }

    #[test]
    fn it_waits_longer_each_time_but_never_too_long() {
        let (retry, start) = (Retry::new(true), Instant::now());
        assert!(tries(&retry, start, 100).is_empty(), "nothing is missing");
        retry.failed(start);
        assert_eq!(tries(&retry, start, 2000), [20, 60, 140, 300, 620, 1220, 1820]);
    }

    #[test]
    fn only_its_own_tries_make_it_wait_longer() {
        let (retry, start) = (Retry::new(true), Instant::now());
        for _ in 0..10 {
            retry.begin();
            retry.failed(start);
        }
        assert_eq!(tries(&retry, start, 100), [20, 60]);
        retry.succeeded();
        retry.begin();
        retry.failed(start);
        assert_eq!(tries(&retry, start, 50), [20]);
    }

    #[test]
    fn it_tries_at_once_when_the_connection_is_back() {
        let (retry, start) = (Retry::new(true), Instant::now());
        retry.failed(start);
        let later = start + Duration::from_hours(1);
        assert!(!retry.is_time(false, later), "it cannot work");
        assert!(retry.is_time(true, start + Duration::from_secs(1)));
        retry.begin();
        assert!(!retry.is_time(true, later), "all is there");
    }
}
