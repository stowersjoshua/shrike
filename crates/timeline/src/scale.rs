//! Dates to pixels and back, with continuous zoom.

use std::ops::Range;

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

    /// Shows all `days` in `width` pixels, with some space on both sides.
    pub fn fit(days: Range<f64>, width: f64, space: f64) -> Self {
        let length = (days.end - days.start).max(1.0);
        let middle = (days.start + days.end) / 2.0;
        Self::new((width - 2.0 * space).max(1.0) / length, middle, width / 2.0)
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

    /// Zooms by a factor and keeps the date at `x` where it is.
    #[must_use]
    pub fn zoom_by(self, factor: f64, x: f64) -> Self {
        self.zoom_to(self.pixels_per_day * factor, x)
    }

    #[must_use]
    pub fn zoom_to(self, pixels_per_day: f64, x: f64) -> Self {
        if pixels_per_day.is_finite() { Self::new(pixels_per_day, self.day_at(x), x) } else { self }
    }

    /// Positive values move towards later dates.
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
