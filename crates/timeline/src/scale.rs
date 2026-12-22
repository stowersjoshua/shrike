//! Dates to pixels and back, with continuous zoom.

use std::ops::Range;

use jiff::civil::Date;

use crate::day::{Days, day_number};
use crate::range::accepted_days;

/// Where a date is on screen. `x` is measured from the left edge of the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scale {
    left: f64,
    pixels_per_day: f64,
}

/// Named zoom steps for menus. Every value between them is possible too.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Zoom {
    Days,
    Weeks,
    Months,
    Quarters,
    Years,
}

impl Zoom {
    pub const ALL: [Self; 5] = [Self::Days, Self::Weeks, Self::Months, Self::Quarters, Self::Years];

    pub fn pixels_per_day(self) -> f64 {
        match self {
            Self::Days => 40.0,
            Self::Weeks => 16.0,
            Self::Months => 5.0,
            Self::Quarters => 1.8,
            Self::Years => 0.6,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Days => "Days",
            Self::Weeks => "Weeks",
            Self::Months => "Months",
            Self::Quarters => "Quarters",
            Self::Years => "Years",
        }
    }
}

impl Scale {
    /// Ten years in about 730 pixels.
    pub const MIN_PIXELS_PER_DAY: f64 = 0.2;
    pub const MAX_PIXELS_PER_DAY: f64 = 96.0;

    /// Shows `day` at `x`.
    pub fn new(pixels_per_day: f64, day: f64, x: f64) -> Self {
        let pixels_per_day = if pixels_per_day.is_finite() {
            pixels_per_day.clamp(Self::MIN_PIXELS_PER_DAY, Self::MAX_PIXELS_PER_DAY)
        } else {
            Zoom::Weeks.pixels_per_day()
        };
        Self { left: day - x / pixels_per_day, pixels_per_day }
    }

    /// Shows all `days` in `width` pixels, with some space on both sides. Shows the first of them
    /// if they do not fit even at the smallest scale; the middle can be empty then.
    pub fn fit(days: Range<f64>, width: f64, space: f64) -> Self {
        let length = (days.end - days.start).max(1.0);
        let middle = (days.start + days.end) / 2.0;
        let wanted = (width - 2.0 * space).max(1.0) / length;
        if wanted < Self::MIN_PIXELS_PER_DAY {
            return Self::new(wanted, days.start, space);
        }
        Self::new(wanted, middle, width / 2.0)
    }

    pub fn pixels_per_day(self) -> f64 {
        self.pixels_per_day
    }

    pub fn x_of(self, day: f64) -> f64 {
        (day - self.left) * self.pixels_per_day
    }

    pub fn day_at(self, x: f64) -> f64 {
        self.left + x / self.pixels_per_day
    }

    /// The days in view.
    pub fn visible(self, width: f64) -> Range<f64> {
        self.left..self.day_at(width)
    }

    /// The same scale where a plan with these bars is opened: at its beginning if that also shows
    /// today, otherwise a while before today. If no bar at all would be on screen then, at the one
    /// that is nearest to today.
    #[must_use]
    pub fn opening(self, bars: impl Iterator<Item = Days>, today: Date, width: f64) -> Self {
        let per_day = self.pixels_per_day;
        let today = f64::from(day_number(today)) + 0.5;
        let around_today = Self::new(per_day, today, width / 3.0);
        let shown = around_today.visible(width);
        let mut first = f64::INFINITY;
        // The end of the last bar before what is shown, and the start of the first one after it.
        let (mut before, mut after) = (f64::NEG_INFINITY, f64::INFINITY);
        let mut is_near = false;
        for bar in bars {
            let (start, end) = (f64::from(bar.start), f64::from(bar.end));
            first = first.min(start);
            if end <= shown.start {
                before = before.max(end);
            } else if start >= shown.end {
                after = after.min(start);
            } else {
                is_near = true;
            }
        }
        let from_start = Self::new(per_day, first, 22.0);
        if first.is_infinite() {
            around_today
        } else if (0.0..width * 0.7).contains(&from_start.x_of(today)) {
            from_start
        } else if is_near {
            around_today
        } else if today - before <= after - today {
            // What led up to it is worth more space than the empty weeks that follow.
            Self::new(per_day, before, width * 2.0 / 3.0)
        } else {
            Self::new(per_day, after, 22.0)
        }
    }

    /// Goes back to where a task can be: some days around these and around all that Wrike accepts.
    #[must_use]
    pub fn kept_near(self, days: Range<f64>, room: f64, width: f64) -> Self {
        let accepted = accepted_days();
        let first = days.start.min(accepted.start.into()) - room;
        let last = days.end.max(accepted.end.into()) + room;
        let shown = self.visible(width);
        let left = shown.start.min(last - (shown.end - shown.start)).max(first);
        if left == self.left { self } else { Self::new(self.pixels_per_day, left, 0.0) }
    }

    /// Zooms by a factor and keeps the date at `x` where it is.
    #[must_use]
    pub fn zoom_by(self, factor: f64, x: f64) -> Self {
        self.zoom_to(self.pixels_per_day * factor, x)
    }

    #[must_use]
    pub fn zoom_to(self, pixels_per_day: f64, x: f64) -> Self {
        if pixels_per_day.is_finite() { Self::new(pixels_per_day, self.day_at(x), x) } else { self }
    }

    /// Positive values move toward later dates.
    #[must_use]
    pub fn scroll_by(self, pixels: f64) -> Self {
        Self { left: self.left + pixels / self.pixels_per_day, ..self }
    }

    #[must_use]
    pub fn center_on(self, day: f64, width: f64) -> Self {
        Self::new(self.pixels_per_day, day, width / 2.0)
    }

    /// Keeps the date in the middle when the timeline changes its width.
    #[must_use]
    pub fn resize(self, from: f64, to: f64) -> Self {
        self.center_on(self.day_at(from / 2.0), to)
    }

    /// Scrolls as little as possible to show `days`; prefers the start if they do not fit.
    #[must_use]
    pub fn reveal(self, days: Range<f64>, width: f64, space: f64) -> Self {
        let (from, to) = (self.x_of(days.start) - space, self.x_of(days.end) + space);
        if from < 0.0 || to - from > width {
            self.scroll_by(from)
        } else if to > width {
            self.scroll_by(to - width)
        } else {
            self
        }
    }

    /// The named step that is closest to the current zoom.
    pub fn zoom(self) -> Zoom {
        let distance = |z: Zoom| (z.pixels_per_day() / self.pixels_per_day).ln().abs();
        let nearer = |a: Zoom, b: Zoom| if distance(b) < distance(a) { b } else { a };
        Zoom::ALL.into_iter().fold(Zoom::Weeks, nearer)
    }
}
