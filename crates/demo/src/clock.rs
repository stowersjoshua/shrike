//! Where the demo gets the time from.

use std::fmt;
use std::sync::Arc;

use jiff::civil::{Date, date};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

/// The Monday every date in the data set is written against.
pub(crate) const DEMO_MONDAY: Date = date(2027, 1, 18);

/// A source of the current time that tests and golden images can hold still.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> ZonedDateTime + Send + Sync>);

impl Clock {
    /// Always Monday 2027-01-18 10:00 UTC. Use it for tests and golden images.
    pub fn fixed() -> Self {
        // The date is a valid constant, so the fallback is never used.
        let now = DEMO_MONDAY
            .at(10, 0, 0, 0)
            .to_zoned_datetime(TimeZone::UTC)
            .unwrap_or_else(|_| Timestamp::UNIX_EPOCH.to_zoned_datetime(TimeZone::UTC));
        Self::from_fn(move || now.clone())
    }

    /// The real time in the user's time zone. The plan is shifted by whole weeks to surround today.
    #[expect(clippy::disallowed_methods, reason = "this is the clock that others are given")]
    pub fn system() -> Self {
        Self::from_fn(ZonedDateTime::now)
    }

    /// Any other source, such as a time a test moves by hand.
    pub fn from_fn(now: impl Fn() -> ZonedDateTime + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    pub fn now(&self) -> ZonedDateTime {
        (self.0)()
    }

    /// The day views should treat as today.
    pub fn today(&self) -> Date {
        self.now().date()
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Clock").field(&self.now()).finish()
    }
}
