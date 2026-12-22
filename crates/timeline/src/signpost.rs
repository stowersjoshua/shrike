//! Pointers to bars that are out of view: an arrow and dates at the edge of their row.

use std::ops::Range;

use jiff::civil::Date;

use crate::describe::cell_date;
use crate::{Days, Item, LinkShape, Metrics, Rect};

/// Where a bar is that cannot be seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// Earlier than everything on screen, so at the left edge.
    Before,
    After,
}

/// Points to a bar that is completely before or after the dates on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Signpost {
    pub row: usize,
    pub item: Item,
    pub side: Side,
    /// What lights up below the pointer.
    pub rect: Rect,
    /// The square around the arrow.
    pub arrow: Rect,
    /// The dates in the longest form that fits. Empty if there is only room for the arrow.
    pub text: String,
}

/// Between the edge of the timeline and a signpost.
const INSET: f64 = 4.0;
/// Around the arrow and the text.
const PADDING: f64 = 5.0;
/// Between the arrow and the text.
const GAP: f64 = 5.0;
/// Around a line that must not be covered, and around one with a mark for a contradiction on it.
const CLEAR: f64 = 4.0;
const CLEAR_OF_MARK: f64 = 10.0;

impl Signpost {
    /// Left edge of a text that turned out to be this wide.
    pub fn text_x(&self, width: f64) -> f64 {
        match self.side {
            Side::Before => self.arrow.right() + GAP,
            Side::After => self.arrow.x - GAP - width,
        }
    }

    /// Whether a click at `x` in this row means it. It also reacts between itself and the edge,
    /// where a pointer that is pushed against the edge ends up.
    pub(crate) fn takes(&self, x: f64) -> bool {
        let edge = INSET + 1.0;
        (self.rect.x - edge..=self.rect.right() + edge).contains(&x)
    }
}

/// A row that needs a signpost.
pub(crate) struct Wanted {
    pub row: usize,
    pub item: Item,
    pub side: Side,
    /// The dates of the bar.
    pub days: Days,
    /// Vertical middle of the row.
    pub middle: f64,
}

/// What is on screen around the signposts.
pub(crate) struct Around<'a> {
    pub width: f64,
    pub metrics: &'a Metrics,
    pub today: Date,
    pub today_x: f64,
}

/// Puts signposts where they cover no link. The nearer end of a bar is said if both do not fit.
pub(crate) fn signposts(wanted: &[Wanted], links: &[LinkShape], a: &Around<'_>) -> Vec<Signpost> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let height = (a.metrics.bar_height + 4.0).min(a.metrics.row_height - 4.0);
    let mut lines = Lines::new(wanted, height, a.width);
    for link in links {
        lines.add(link);
    }
    wanted
        .iter()
        .zip(lines.blocked)
        .filter_map(|(wanted, mut blocked)| {
            blocked.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
            place(wanted, &blocked, height, a)
        })
        .collect()
}

/// From here on, `along` is the distance from the edge that a signpost is at.
fn along(side: Side, x: f64, width: f64) -> f64 {
    match side {
        Side::Before => x,
        Side::After => width - x,
    }
}

/// The upright lines through each row that has a signpost.
struct Lines<'a> {
    wanted: &'a [Wanted],
    height: f64,
    width: f64,
    blocked: Vec<Vec<Range<f64>>>,
}

impl<'a> Lines<'a> {
    fn new(wanted: &'a [Wanted], height: f64, width: f64) -> Self {
        Self { wanted, height, width, blocked: vec![Vec::new(); wanted.len()] }
    }

    fn add(&mut self, link: &LinkShape) {
        let clear = if link.conflict { CLEAR_OF_MARK } else { CLEAR };
        for piece in link.route.points().windows(2) {
            let (a, b) = (piece[0], piece[1]);
            // A level line in a row begins or ends at the bar that is out of view, and gives way:
            // see `LinkShape::gaps`.
            let is_upright = (a.x - b.x).abs() < 0.5;
            if !is_upright || a.x < -clear || a.x > self.width + clear {
                continue;
            }
            let reach = self.height / 2.0;
            let (top, bottom) = (a.y.min(b.y) - reach, a.y.max(b.y) + reach);
            let first = self.wanted.partition_point(|wanted| wanted.middle < top);
            for (wanted, blocked) in self.wanted[first..].iter().zip(&mut self.blocked[first..]) {
                if wanted.middle > bottom {
                    break;
                }
                let at = along(wanted.side, a.x, self.width);
                blocked.push(at - clear..at + clear);
            }
        }
    }
}

/// `blocked` is sorted by its beginnings.
fn place(wanted: &Wanted, blocked: &[Range<f64>], height: f64, a: &Around<'_>) -> Option<Signpost> {
    let arrow = a.metrics.letter_width.round();
    let forms = forms(wanted, a.today);
    let width = |text: &str| match text.chars().count() {
        0 => arrow + 2.0 * PADDING,
        letters => arrow + 2.0 * PADDING + GAP + (letters as f64 * a.metrics.letter_width).ceil(),
    };
    let least = width("");

    // As close to the edge as the arrow fits between the lines.
    let mut start = INSET;
    let mut end = a.width - INSET;
    for line in blocked {
        if line.end <= start {
            continue;
        }
        if line.start >= start + least {
            end = end.min(line.start);
            break;
        }
        start = line.end;
    }
    // Beyond the middle it would point to an edge that is far away.
    if start + least > end || start > a.width / 2.0 {
        return None;
    }
    let fits = |end: f64| forms.iter().find(|text| start + width(text) <= end);
    // Today's line may be behind a text, as it is behind titles, but better it is not.
    let today = along(wanted.side, a.today_x, a.width) - CLEAR;
    let before_today = if today > start { fits(end.min(today)) } else { None };
    let text = before_today.or_else(|| fits(end)).cloned().unwrap_or_default();

    let (size, top) = (width(&text), wanted.middle - height / 2.0);
    let left = |start: f64, size: f64| match wanted.side {
        Side::Before => start,
        Side::After => a.width - start - size,
    };
    Some(Signpost {
        row: wanted.row,
        item: wanted.item,
        side: wanted.side,
        rect: Rect { x: left(start, size), y: top, width: size, height },
        arrow: Rect {
            x: left(start + PADDING, arrow),
            y: wanted.middle - arrow / 2.0,
            width: arrow,
            height: arrow,
        },
        text,
    })
}

/// From long to short.
fn forms(wanted: &Wanted, today: Date) -> Vec<String> {
    let (first, last) = (wanted.days.first(), wanted.days.last());
    let nearer = match wanted.side {
        Side::Before => cell_date(last, today),
        Side::After => cell_date(first, today),
    };
    if first == last {
        return vec![nearer];
    }
    vec![format!("{} → {}", cell_date(first, today), cell_date(last, today)), nearer]
}
