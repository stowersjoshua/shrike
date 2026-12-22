//! The current time, which tests and the demo can hold still.

use gtk::glib;
use gtk::prelude::*;
use jiff::civil::{Date, Weekday};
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

/// The day that weeks begin on where the user lives: Sunday in the United States, Monday in most
/// of Europe. The same as in the date picker, because GTK's calendar is what knows it.
pub fn first_weekday() -> Weekday {
    thread_local! {
        // The region does not change while the application runs.
        static FIRST: Weekday = read_first_weekday();
    }
    FIRST.with(|first| *first)
}

fn read_first_weekday() -> Weekday {
    let calendar = gtk::Calendar::new();
    // February 1, 2026 is a Sunday, so what comes before it in its row tells where the row begins.
    if let Ok(day) = glib::DateTime::from_utc(2026, 2, 1, 12, 0, 0.0) {
        calendar.set_date(&day);
    }
    let children = std::iter::successors(calendar.last_child(), WidgetExt::prev_sibling);
    for child in children {
        let cells = std::iter::successors(child.first_child(), WidgetExt::next_sibling);
        let mut days = cells.filter(|cell| cell.has_css_class("day-number")).peekable();
        if days.peek().is_some() {
            let before = days.take_while(|day| day.has_css_class("other-month")).count() % 7;
            return Weekday::Sunday.wrapping_sub(i64::try_from(before).unwrap_or(0));
        }
    }
    Weekday::Sunday
}
