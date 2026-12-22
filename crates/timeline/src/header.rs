//! The two date bands above the timeline, the shading of days off and the today line.

use jiff::civil::{Date, Weekday, date};
use model::WorkCalendar;

use crate::{Metrics, Scale, date_of, day_number};

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// The coarse band, such as months.
    pub top: Vec<HeaderCell>,
    /// The fine band, such as weeks. A grid line belongs at the start of each cell.
    pub bottom: Vec<HeaderCell>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeaderCell {
    /// First day of the cell.
    pub day: i32,
    pub x: f64,
    pub width: f64,
    /// Left edge of the text. It stays in view while its cell is partly scrolled out.
    pub text_x: f64,
    /// The longest form that fits. Empty if none does.
    pub text: String,
}

/// Below this many pixels per day, single days off are noise.
const SHADE_FROM: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Day,
    Week,
    Month,
    Quarter,
    Year,
    Decade,
}

impl Unit {
    /// Shortest length in days, and the letters its shortest label needs.
    fn size(self) -> (f64, f64) {
        match self {
            Self::Day => (1.0, 2.0),
            Self::Week => (7.0, 2.0),
            Self::Month => (28.0, 3.0),
            Self::Quarter => (90.0, 2.0),
            Self::Year | Self::Decade => (365.0, 4.0),
        }
    }

    fn above(self) -> Self {
        match self {
            Self::Day | Self::Week => Self::Month,
            Self::Month | Self::Quarter => Self::Year,
            Self::Year | Self::Decade => Self::Decade,
        }
    }

    /// Start of the unit that contains `day`.
    fn floor(self, day: i32, first_weekday: Weekday) -> i32 {
        let d = date_of(day);
        let first = |year: i16, month: i8| day_number(date(year, month, 1));
        match self {
            Self::Day => day,
            Self::Week => day - i32::from(first_weekday.until(d.weekday())),
            Self::Month => first(d.year(), d.month()),
            Self::Quarter => first(d.year(), (d.month() - 1) / 3 * 3 + 1),
            Self::Year => first(d.year(), 1),
            Self::Decade => first(d.year().div_euclid(10) * 10, 1),
        }
    }

    /// Start of the unit after the one that starts at `day`.
    fn next(self, day: i32, first_weekday: Weekday) -> i32 {
        // A step that always lands in the following unit, whatever its length.
        let step = match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 31,
            Self::Quarter => 95,
            Self::Year => 366,
            Self::Decade => 3_660,
        };
        self.floor(day + step, first_weekday)
    }

    /// Formats from long to short, each with the letters its longest text needs.
    fn formats(self, top: bool) -> &'static [(&'static str, f64)] {
        match self {
            Self::Day => &[("%a %-d", 6.0), ("%-d", 2.0)],
            Self::Week => &[("%-d", 2.0)],
            Self::Month if top => &[("%B %Y", 14.0), ("%b %Y", 8.0), ("%b", 3.0)],
            Self::Month => &[("%B", 9.0), ("%b", 3.0)],
            Self::Quarter => &[("Q%q", 2.0)],
            Self::Year => &[("%Y", 4.0)],
            Self::Decade => &[("%Ys", 5.0)],
        }
    }
}

/// The bands for the visible days. The finest unit whose labels fit goes at the bottom.
/// Weeks begin on `first_weekday`.
pub fn header(scale: Scale, width: f64, metrics: &Metrics, first_weekday: Weekday) -> Header {
    let room = |letters: f64| letters * metrics.letter_width + 2.0 * metrics.label_padding;
    let fits = |unit: &Unit| {
        let (days, letters) = unit.size();
        days * scale.pixels_per_day() >= room(letters)
    };
    let units = [Unit::Day, Unit::Week, Unit::Month, Unit::Quarter];
    let bottom = units.into_iter().find(fits).unwrap_or(Unit::Year);

    let band = |unit: Unit, top: bool| {
        let visible = scale.visible(width);
        // One form for the whole band, so that it does not change from month to month.
        let shortest = unit.size().0 * scale.pixels_per_day();
        let format = unit.formats(top).iter().find(|(_, letters)| room(*letters) <= shortest);
        let mut cells = Vec::new();
        let mut day = unit.floor(visible.start.floor() as i32, first_weekday);
        while f64::from(day) < visible.end {
            let next = unit.next(day, first_weekday);
            if next <= day {
                break; // The end of the calendar.
            }
            let (x, end) = (scale.x_of(f64::from(day)), scale.x_of(f64::from(next)));
            let text =
                format.map_or_else(String::new, |(f, _)| date_of(day).strftime(f).to_string());
            let letters = text.chars().count() as f64;
            let latest = end - metrics.label_padding - letters * metrics.letter_width;
            let start = x + metrics.label_padding;
            let text_x = if top { start.max(metrics.label_padding).min(latest) } else { start };
            cells.push(HeaderCell { day, x, width: end - x, text_x, text });
            day = next;
        }
        cells
    };
    Header { top: band(bottom.above(), true), bottom: band(bottom, false) }
}

/// Left and right edge of each run of non-working days in view. Empty when days are too narrow.
pub fn days_off(scale: Scale, width: f64, calendar: &WorkCalendar) -> Vec<(f64, f64)> {
    let mut runs: Vec<(i32, i32)> = Vec::new();
    if scale.pixels_per_day() < SHADE_FROM {
        return Vec::new();
    }
    let days = calendar.days(false);
    let visible = scale.visible(width);
    for day in visible.start.floor() as i32..visible.end.ceil() as i32 {
        if days.is_working(date_of(day)) {
            continue;
        }
        match runs.last_mut() {
            Some((_, end)) if *end == day => *end = day + 1,
            _ => runs.push((day, day + 1)),
        }
    }
    let x = |day: i32| scale.x_of(f64::from(day));
    runs.into_iter().map(|(from, to)| (x(from), x(to))).collect()
}

/// Where the today line goes: the middle of the day.
pub fn today_x(scale: Scale, today: Date) -> f64 {
    scale.x_of(f64::from(day_number(today)) + 0.5)
}
