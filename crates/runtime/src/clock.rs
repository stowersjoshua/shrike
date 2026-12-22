//! The only place where the application reads the clock.

use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use rustix::time::{ClockId, clock_gettime};
use sync::Moment;

#[expect(clippy::disallowed_methods, reason = "everything else gets the time from here")]
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// For the engine, which waits by a clock that nobody can set and that goes on during sleep.
pub(crate) fn moment() -> Moment {
    let steady = clock_gettime(ClockId::Boottime);
    let steady = Duration::new(
        u64::try_from(steady.tv_sec).unwrap_or_default(),
        u32::try_from(steady.tv_nsec).unwrap_or_default(),
    );
    Moment { wall: now(), steady }
}

/// A difference that no ordinary correction of the clock makes.
const JUMP: SignedDuration = SignedDuration::from_secs(5);

/// Notices when the wall clock did not go as far as time did: somebody set it, or the computer
/// slept, which stops the other clock.
#[derive(Debug)]
pub(crate) struct JumpWatch {
    wall: Timestamp,
    steady: Instant,
}

impl JumpWatch {
    pub(crate) fn new() -> Self {
        Self { wall: now(), steady: Instant::now() }
    }

    /// By how much the clock jumped since the last call, if it did.
    pub(crate) fn check(&mut self) -> Option<SignedDuration> {
        self.compare(now(), Instant::now())
    }

    fn compare(&mut self, wall: Timestamp, steady: Instant) -> Option<SignedDuration> {
        let passed = SignedDuration::try_from(steady - self.steady).unwrap_or_default();
        let jump = wall.duration_since(self.wall) - passed;
        (self.wall, self.steady) = (wall, steady);
        (jump.abs() > JUMP).then_some(jump)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steady_time_goes_on() {
        let first = moment();
        std::thread::park_timeout(Duration::from_millis(3));
        let second = moment();
        let passed = second.steady - first.steady;
        assert!(passed > Duration::ZERO && passed < Duration::from_secs(60), "{passed:?}");
    }

    #[test]
    fn only_a_jump_is_reported() {
        let mut watch = JumpWatch::new();
        let (wall, steady) = (watch.wall, watch.steady);
        let after = |wall_seconds: i64, seconds: u64| {
            (wall + SignedDuration::from_secs(wall_seconds), steady + Duration::from_secs(seconds))
        };
        let mut check = |(wall, steady)| watch.compare(wall, steady).map(|jump| jump.as_secs());
        assert_eq!(check(after(60, 60)), None, "time passes");
        assert_eq!(check(after(122, 120)), None, "the clock is corrected a little");
        assert_eq!(check(after(3_722, 120)), Some(3_600), "the computer slept");
        assert_eq!(check(after(3_782, 180)), None, "reported once");
        assert_eq!(check(after(182, 180)), Some(-3_600), "somebody set the clock back");
    }
}
