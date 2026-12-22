//! Where everything goes: lanes, overflow, pixels, and what is under the pointer. No GTK.
//!
//! Days are counted from the first day of a week long ago, so the week of a day is `day / 7` and
//! its column is `day % 7`, whatever day a week starts on.

use std::cmp::Reverse;
use std::collections::HashMap;

use jiff::civil::{Date, Weekday, date};
use model::TaskId;
use model::calendar::{add_days, days_between};

pub type Day = i32;
pub type Week = i32;

/// From 1900 to 2200. Anything outside is shown at the edge, because it can only be a typo.
pub const WEEKS: Week = 15_653;
const EPOCH: Date = date(1900, 1, 1);

/// Turns dates into day numbers and back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Days {
    /// Day zero, on the weekday that begins a week.
    origin: Date,
}

impl Days {
    pub fn starting_on(weekday: Weekday) -> Self {
        // The epoch is a Monday.
        let back = (7 - i64::from(weekday.to_monday_zero_offset())) % 7;
        Self { origin: add_days(EPOCH, -back) }
    }

    pub fn number(self, date: Date) -> Day {
        let last = i64::from(WEEKS * 7 - 1);
        i32::try_from(days_between(self.origin, date).clamp(0, last)).unwrap_or(0)
    }

    pub fn date(self, day: Day) -> Date {
        add_days(self.origin, day.into())
    }
}

pub fn week_of(day: Day) -> Week {
    day.div_euclid(7)
}

pub fn column_of(day: Day) -> usize {
    day.rem_euclid(7).unsigned_abs() as usize
}

pub fn first_day(week: Week) -> Day {
    week * 7
}

/// A task on the grid, both days inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub task: TaskId,
    pub first: Day,
    pub last: Day,
    /// Covers other bars, as a task does its subtasks. Such bars are below all others.
    pub is_summary: bool,
}

impl Span {
    pub fn covers(&self, day: Day) -> bool {
        (self.first..=self.last).contains(&day)
    }
}

/// The part of a span that lies in one week.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    /// Position in the list of spans.
    pub span: usize,
    pub lane: usize,
    /// First and last column, both inclusive.
    pub from: usize,
    pub to: usize,
    /// Whether the span really begins and ends here, or goes on in another week.
    pub begins: bool,
    pub ends: bool,
}

impl Segment {
    pub fn covers(&self, column: usize) -> bool {
        (self.from..=self.to).contains(&column)
    }

    fn mask(&self) -> u8 {
        (self.from..=self.to).fold(0, |mask, column| mask | 1 << column)
    }
}

/// The lanes of all spans in all weeks.
///
/// They depend only on the spans, never on the size of the window or on what is scrolled into
/// view. What goes on from the week before comes first and keeps its order, so a bar never jumps
/// below another one that it was above; what begins in a week takes the highest free lane.
/// Summaries are long and say little, so they are at the bottom and the first to be hidden.
#[derive(Clone, Debug, Default)]
pub struct Lanes {
    weeks: HashMap<Week, Vec<Segment>>,
}

impl Lanes {
    /// Of spans that begin on the same day the longer one is higher, then the one listed first.
    pub fn new(spans: &[Span]) -> Self {
        let mut order: Vec<usize> = (0..spans.len()).collect();
        order.sort_by_key(|&at| (spans[at].first, Reverse(spans[at].last), at));

        let mut weeks = HashMap::new();
        let mut next = order.into_iter().peekable();
        // Goes on from the week before, highest first.
        let mut open: Vec<usize> = Vec::new();
        let mut week = 0;
        loop {
            if open.is_empty() {
                let Some(&at) = next.peek() else { break };
                week = week_of(spans[at].first);
            }
            let days = first_day(week)..first_day(week + 1);
            let mut taken: Vec<u8> = Vec::new();
            let mut segments: Vec<Segment> = Vec::new();
            let mut starting = Vec::new();
            while let Some(at) = next.next_if(|&at| spans[at].first < days.end) {
                starting.push(at);
            }
            let mut row: Vec<usize> = open.drain(..).chain(starting).collect();
            row.sort_by_key(|&at| spans[at].is_summary);
            let mut highest = None;
            for span in row {
                let Span { first, last, is_summary, .. } = spans[span];
                let highest = if is_summary { *highest.get_or_insert(taken.len()) } else { 0 };
                let mut segment = Segment {
                    span,
                    lane: 0,
                    from: column_of(first.max(days.start)),
                    to: column_of(last.min(days.end - 1)),
                    begins: first >= days.start,
                    ends: last < days.end,
                };
                let mask = segment.mask();
                let free = taken[highest..].iter().position(|t| t & mask == 0);
                segment.lane = free.map_or(taken.len(), |lane| highest + lane);
                if segment.lane == taken.len() {
                    taken.push(0);
                }
                taken[segment.lane] |= mask;
                segments.push(segment);
            }
            segments.sort_by_key(|s| (s.lane, s.from));
            open.extend(segments.iter().filter(|s| !s.ends).map(|s| s.span));
            weeks.insert(week, segments);
            week += 1;
        }
        Self { weeks }
    }

    pub fn week(&self, week: Week) -> &[Segment] {
        self.weeks.get(&week).map_or(&[], Vec::as_slice)
    }
}

/// One week as it fits into a row of the grid.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeekLayout {
    /// The bars that are drawn.
    pub shown: Vec<Segment>,
    /// How many tasks of each day are not. Their number takes the lowest lane.
    pub more: [usize; 7],
    /// The lane of the "+N more" labels.
    pub more_lane: usize,
}

impl WeekLayout {
    /// Lanes from `capacity` on do not fit. A bar in the lowest lane gives way on every one of
    /// its days if there is a number to show on any of them.
    pub fn fit(segments: &[Segment], capacity: usize) -> Self {
        let lowest = capacity.saturating_sub(1);
        let below = segments.iter().filter(|s| s.lane >= capacity);
        let crowded = below.fold(0, |mask, s| mask | s.mask());
        let mut this = Self { more_lane: lowest, ..Self::default() };
        for segment in segments {
            if segment.lane < lowest || (segment.lane < capacity && segment.mask() & crowded == 0) {
                this.shown.push(*segment);
            } else {
                this.more[segment.from..=segment.to].iter_mut().for_each(|count| *count += 1);
            }
        }
        this
    }

    /// The bars on one day, from top to bottom.
    pub fn on(&self, column: usize) -> impl Iterator<Item = &Segment> {
        self.shown.iter().filter(move |s| s.covers(column))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }
}

/// Sizes that follow the font and the density.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Height of the line with the number of the day.
    pub head: f64,
    /// From one lane to the next, and the bar in it.
    pub lane: f64,
    pub bar: f64,
}

/// Space between a bar's end and the edge of its day.
const INSET: f64 = 3.0;
/// How far from its end a bar can be grabbed to resize it.
const EDGE: f64 = 7.0;
/// The part in the middle that always moves the bar, however short it is.
const BODY: f64 = 14.0;

impl Metrics {
    /// The lowest row in which a bar and the number of hidden ones fit.
    pub fn min_row(&self) -> f64 {
        self.head + 2.0 * self.lane + 2.0
    }

    pub fn capacity(&self, row: f64) -> usize {
        ((row - self.head - 2.0) / self.lane).floor().max(1.0) as usize
    }
}

/// The visible part of the grid, in pixels from its top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub width: f64,
    pub height: f64,
    /// Height of a week.
    pub row: f64,
    /// What is above the visible part.
    pub scroll: f64,
    pub metrics: Metrics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Grip {
    Body,
    Start,
    Due,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Bar { span: usize, grip: Grip, day: Day },
    More(Day),
    Day(Day),
}

impl Grid {
    /// Left edge of a column, in whole pixels so that lines are sharp. Column 7 is the right edge.
    pub fn column(&self, column: usize) -> f64 {
        (self.width * column as f64 / 7.0).round()
    }

    pub fn row_top(&self, week: Week) -> f64 {
        f64::from(week) * self.row - self.scroll
    }

    pub fn weeks(&self) -> std::ops::RangeInclusive<Week> {
        let last = (self.scroll + self.height - 1.0).max(self.scroll);
        self.week_at(0.0)..=((last / self.row).floor() as Week).min(WEEKS - 1)
    }

    pub fn week_at(&self, y: f64) -> Week {
        (((y + self.scroll) / self.row).floor() as Week).clamp(0, WEEKS - 1)
    }

    /// The nearest day, also for a point outside, where a drag can go.
    pub fn day_at(&self, x: f64, y: f64) -> Day {
        let column = (1..7).filter(|&column| x >= self.column(column)).count();
        let y = y.clamp(0.0, (self.height - 1.0).max(0.0));
        first_day(self.week_at(y)) + column as Day
    }

    pub fn day(&self, day: Day) -> Rect {
        let (x, right) = (self.column(column_of(day)), self.column(column_of(day) + 1));
        Rect { x, y: self.row_top(week_of(day)), width: right - x, height: self.row }
    }

    /// The lane under a point, as if there were bars all the way down.
    pub fn lane_at(&self, y: f64) -> usize {
        let inside = y - self.row_top(self.week_at(y)) - self.metrics.head;
        let last = self.metrics.capacity(self.row) - 1;
        ((inside / self.metrics.lane).max(0.0) as usize).min(last)
    }

    fn lane_top(&self, week: Week, lane: usize) -> f64 {
        self.row_top(week) + self.metrics.head + lane as f64 * self.metrics.lane
    }

    /// A bar. It touches the edge of the grid where it goes on in another week.
    pub fn bar(&self, week: Week, segment: &Segment) -> Rect {
        let x = self.column(segment.from) + if segment.begins { INSET } else { 0.0 };
        let right = self.column(segment.to + 1) - if segment.ends { INSET - 1.0 } else { 0.0 };
        let y = self.lane_top(week, segment.lane);
        Rect { x, y, width: (right - x).max(1.0), height: self.metrics.bar }
    }

    /// The label with the number of hidden tasks.
    pub fn more(&self, day: Day, layout: &WeekLayout) -> Rect {
        let cell = self.day(day);
        let y = self.lane_top(week_of(day), layout.more_lane);
        Rect { y, height: self.metrics.bar, ..cell }
    }

    /// What is at a point. `resizable` tells whether the ends of a span can be dragged.
    pub fn hit(
        &self,
        (x, y): (f64, f64),
        layout: &WeekLayout,
        resizable: impl Fn(usize) -> bool,
    ) -> Hit {
        let day = self.day_at(x, y);
        let week = week_of(day);
        for segment in layout.on(column_of(day)) {
            // The gap below belongs to the bar, so that no point between two bars is dead.
            let rect = Rect { height: self.metrics.lane, ..self.bar(week, segment) };
            if !rect.contains(x, y) {
                continue;
            }
            let edge = EDGE.min(((rect.width - BODY) / 2.0).max(0.0));
            let grip = if !resizable(segment.span) {
                Grip::Body
            } else if segment.ends && x >= rect.right() - edge {
                Grip::Due
            } else if segment.begins && x < rect.x + edge {
                Grip::Start
            } else {
                Grip::Body
            };
            return Hit::Bar { span: segment.span, grip, day };
        }
        if layout.more[column_of(day)] > 0 && self.more(day, layout).contains(x, y) {
            return Hit::More(day);
        }
        Hit::Day(day)
    }
}

#[cfg(test)]
mod tests;
