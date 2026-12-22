//! The current time, which tests and the demo can hold still.

use jiff::civil::Date;
use jiff::{Timestamp, ZonedDateTime};

/// Ask this for the time, never the system: golden images depend on it.
#[derive(Clone, Debug, Default)]
pub struct Clock {
    fixed: Option<ZonedDateTime>,
}

impl Clock {
    pub fn system() -> Self {
        Self { fixed: None }
    }

    /// Always answers with this moment.
    pub fn fixed(at: ZonedDateTime) -> Self {
        Self { fixed: Some(at) }
    }

    pub fn is_fixed(&self) -> bool {
        self.fixed.is_some()
    }

    #[expect(clippy::disallowed_methods, reason = "this is the clock that others are given")]
    pub fn now(&self) -> ZonedDateTime {
        self.fixed.clone().unwrap_or_else(ZonedDateTime::now)
    }

    pub fn timestamp(&self) -> Timestamp {
        self.now().timestamp()
    }

    pub fn today(&self) -> Date {
        self.now().date()
    }
}
