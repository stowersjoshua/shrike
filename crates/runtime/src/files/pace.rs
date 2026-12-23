//! How fast files may be fetched ahead.

use std::time::{Duration, Instant};

/// Wrike allows 400 requests a minute, and the sync makes at most 320 of them. Together with
/// [`PER_SECOND`], this stays below the rest, and the small files of an ordinary task still come
/// one right after the other.
const BURST: f64 = 15.0;
const PER_SECOND: f64 = 1.0;
/// How long to leave Wrike alone when it says that there were too many requests, but not how long
/// to wait.
const PAUSE: Duration = Duration::from_secs(60);

/// Everything that is downloaded counts, but only what is fetched ahead has to wait.
#[derive(Debug)]
pub(super) struct Pace {
    /// Requests that may go out now.
    left: f64,
    at: Instant,
    not_before: Instant,
}

impl Pace {
    pub fn new(now: Instant) -> Self {
        Self { left: BURST, at: now, not_before: now }
    }

    fn advance(&mut self, now: Instant) {
        let passed = now.saturating_duration_since(self.at).as_secs_f64();
        self.left = (self.left + passed * PER_SECOND).min(BURST);
        self.at = now;
    }

    /// How long to wait before the next file may be fetched ahead.
    pub fn wait(&mut self, now: Instant) -> Option<Duration> {
        self.advance(now);
        let missing = Duration::from_secs_f64((1.0 - self.left).max(0.0) / PER_SECOND);
        let wait = missing.max(self.not_before.saturating_duration_since(now));
        (!wait.is_zero()).then_some(wait)
    }

    pub fn spend(&mut self, now: Instant) {
        self.advance(now);
        self.left = (self.left - 1.0).max(0.0);
    }

    pub fn pause(&mut self, now: Instant, retry_after: Option<Duration>) {
        self.not_before = self.not_before.max(now + retry_after.unwrap_or(PAUSE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sync_keeps_its_share_of_the_requests() {
        let begin = Instant::now();
        let (mut pace, mut now, mut sent) = (Pace::new(begin), begin, 0);
        while now < begin + Duration::from_secs(60) {
            match pace.wait(now) {
                Some(wait) => now += wait,
                None => {
                    pace.spend(now);
                    sent += 1;
                }
            }
        }
        assert!((70..=80).contains(&sent), "{sent} in a minute, next to 320 of the sync");
    }

    #[test]
    fn it_waits_when_wrike_says_so() {
        let now = Instant::now();
        let mut pace = Pace::new(now);
        assert_eq!(pace.wait(now), None);
        pace.pause(now, Some(Duration::from_secs(7)));
        assert_eq!(pace.wait(now), Some(Duration::from_secs(7)));
        pace.pause(now, None);
        assert_eq!(pace.wait(now + Duration::from_secs(10)), Some(PAUSE - Duration::from_secs(10)));
        assert_eq!(pace.wait(now + PAUSE), None);
    }
}
