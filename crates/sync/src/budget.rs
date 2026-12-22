//! How many requests may leave, and which go first.

use crate::Priority;
use crate::rng::{Rng, backoff};
use crate::{MINUTE, Ms, SECOND};

/// Requests per second in normal times. With [`BURST`] this is at most 320 in any 60 seconds;
/// Wrike allows 400, and other programs may use the same token.
const RATE: f64 = 5.0;
const BURST: f64 = 20.0;
const SLOWEST: f64 = 0.5;

/// All requests on their way at once.
pub(crate) const PARALLEL: usize = 6;
/// Background requests on their way at once.
const PARALLEL_BACKGROUND: usize = 2;

/// After this long without a turn, a request counts as one step more urgent.
const PATIENCE: Ms = 30 * SECOND;

#[derive(Clone, Debug)]
pub(crate) struct Budget {
    tokens: f64,
    at: Ms,
    rate: f64,
    paused_until: Ms,
    /// When the current pause began.
    paused_at: Ms,
    /// Pauses without a good answer in between.
    pauses: u32,
}

/// Whether a request may leave now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Turn {
    Now,
    /// Not before this time.
    At(Ms),
    /// Not before another request is answered.
    Full,
}

impl Budget {
    pub fn new() -> Self {
        Self { tokens: BURST, at: 0, rate: RATE, paused_until: 0, paused_at: -1, pauses: 0 }
    }

    pub fn advance(&mut self, now: Ms) {
        let passed = (now - self.at).max(0) as f64 / SECOND as f64;
        self.at = now;
        // A tenth of the normal rate comes back every minute.
        self.rate = (self.rate + RATE * 0.1 * passed / 60.0).min(RATE);
        self.tokens = (self.tokens + self.rate * passed).min(BURST);
    }

    /// How urgent a request is after waiting for some time. 0 goes first.
    pub fn urgency(priority: Priority, waited: Ms) -> usize {
        let steps = usize::try_from(waited / PATIENCE).unwrap_or(0);
        (priority as usize).saturating_sub(steps)
    }

    /// `flying` and `background` count the requests on their way.
    pub fn turn(&self, priority: Priority, waited: Ms, flying: usize, background: usize) -> Turn {
        if self.is_paused() {
            return Turn::At(self.paused_until);
        }
        let urgency = Self::urgency(priority, waited);
        if flying >= PARALLEL || (urgency == 3 && background >= PARALLEL_BACKGROUND) {
            return Turn::Full;
        }
        // Less urgent requests leave something in the bucket for the user.
        let needed = 1.0 + [0.0, 4.0, 8.0, 12.0][urgency];
        if self.tokens >= needed {
            return Turn::Now;
        }
        let wait = (needed - self.tokens) / self.rate * SECOND as f64;
        Turn::At(self.at + (wait.ceil() as Ms).max(1))
    }

    pub fn spend(&mut self) {
        self.tokens -= 1.0;
    }

    pub fn is_paused(&self) -> bool {
        self.at < self.paused_until
    }

    /// Wrike asked us to slow down. `asked` is when the refused request left: several requests
    /// can meet the same limit, and that counts once.
    pub fn slow_down(&mut self, asked: Ms, retry_after: Option<Ms>, rng: &mut Rng) {
        if asked >= self.paused_at.max(self.paused_until) || self.pauses == 0 {
            self.pauses += 1;
            self.paused_at = self.at;
            self.rate = (self.rate / 2.0).max(SLOWEST);
            self.paused_until = self.at + backoff(rng, self.pauses, 5 * SECOND, 2 * MINUTE);
        }
        self.paused_until = self.paused_until.max(self.at + retry_after.unwrap_or(0));
        self.tokens = self.tokens.min(1.0);
    }

    pub fn went_well(&mut self) {
        if !self.is_paused() {
            self.pauses = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sends whenever allowed and returns the times.
    fn send_all(budget: &mut Budget, priority: Priority, from: Ms, to: Ms) -> Vec<Ms> {
        let mut sent = Vec::new();
        for now in (from..to).step_by(10) {
            budget.advance(now);
            while budget.turn(priority, 0, 0, 0) == Turn::Now {
                budget.spend();
                sent.push(now);
            }
        }
        sent
    }

    #[test]
    fn never_more_than_320_requests_in_a_minute() {
        let sent = send_all(&mut Budget::new(), Priority::Write, 0, 5 * MINUTE);
        for (first, start) in sent.iter().enumerate() {
            let in_a_minute = sent[first..].iter().take_while(|at| **at < start + MINUTE).count();
            assert!(in_a_minute <= 320, "{in_a_minute}");
        }
        assert!(sent.len() > 1400);
    }

    #[test]
    fn less_urgent_requests_leave_room_for_the_user() {
        let mut budget = Budget::new();
        assert_eq!(send_all(&mut budget, Priority::Background, 0, 10).len(), 8);
        assert_eq!(send_all(&mut budget, Priority::Normal, 0, 10).len(), 4);
        assert_eq!(send_all(&mut budget, Priority::Visible, 0, 10).len(), 4);
        assert_eq!(send_all(&mut budget, Priority::Write, 0, 10).len(), 4);
    }

    #[test]
    fn waiting_makes_urgent() {
        let after = |seconds| Budget::urgency(Priority::Background, seconds * SECOND);
        assert_eq!([after(0), after(29), after(30), after(90), after(900)], [3, 3, 2, 0, 0]);
    }

    #[test]
    fn a_pause_stops_everything_and_halves_the_rate_once() {
        let (mut budget, mut rng) = (Budget::new(), Rng::new(7));
        budget.advance(1000);
        budget.slow_down(900, Some(20 * SECOND), &mut rng);
        budget.slow_down(950, None, &mut rng);
        assert_eq!(budget.turn(Priority::Write, 0, 0, 0), Turn::At(21_000));
        assert!(send_all(&mut budget, Priority::Write, 1000, 21_000).is_empty());
        let next = send_all(&mut budget, Priority::Write, 21_000, 81_000).len();
        assert!((150..200).contains(&next), "{next}");
        // Ten minutes later everything is as before.
        budget.advance(700_000);
        assert_eq!(budget.rate, RATE);
    }
}
