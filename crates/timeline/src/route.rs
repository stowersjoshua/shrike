//! The path of a link line between two bars.

use crate::{Metrics, Point};

/// One end of a bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum End {
    Start,
    Finish,
}

impl End {
    /// The direction that leads away from the bar.
    fn outwards(self) -> f64 {
        match self {
            Self::Start => -1.0,
            Self::Finish => 1.0,
        }
    }
}

/// Where a line meets a bar: the middle of its left or right edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Port {
    pub at: Point,
    pub end: End,
}

/// Horizontal and vertical pieces, then an arrow head.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Route {
    points: [Point; 6],
    len: usize,
    /// The tip, exactly on the edge of the successor's bar, then the two corners behind it.
    pub arrow: [Point; 3],
}

impl Route {
    /// The line to draw. It stops at the back of the arrow head, so the tip stays sharp.
    pub fn points(&self) -> &[Point] {
        &self.points[..self.len]
    }

    pub fn start(&self) -> Point {
        self.points[0]
    }

    pub fn tip(&self) -> Point {
        self.arrow[0]
    }

    /// Left, top, right and bottom edge.
    pub(crate) fn bounds(&self) -> (f64, f64, f64, f64) {
        let start = self.start();
        let mut b = (start.x, start.y, start.x, start.y);
        for p in self.points().iter().chain(&self.arrow) {
            b = (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x), b.3.max(p.y));
        }
        b
    }
}

/// Routes a link between bars in different rows. The line leaves and arrives horizontally from
/// outside, so it crosses neither of its own two bars. Where there is no room for one bend, it
/// runs along the edge of the successor's row, where there are no bars.
pub fn route(from: Port, to: Port, metrics: &Metrics) -> Route {
    let (out, back) = (from.end.outwards(), to.end.outwards());
    let base = Point { x: to.at.x + back * metrics.arrow_length, y: to.at.y };
    // The line must turn at least this far away from each bar.
    let leave = from.at.x + out * metrics.link_stub;
    let approach = base.x + back * metrics.link_stub / 2.0;

    let bend = if out == back {
        // Both ends open to the same side: go around whichever reaches further.
        Some(if out > 0.0 { leave.max(approach) } else { leave.min(approach) })
    } else if (approach - leave) * out >= 0.0 {
        Some(leave)
    } else {
        // Little room: a shorter stub still avoids a detour.
        let shortest = from.at.x + out * 2.0;
        ((approach - shortest) * out >= 0.0).then_some(approach)
    };

    let mut points = [base; 6];
    let len = match bend {
        Some(x) => {
            points[..4].copy_from_slice(&[
                from.at,
                Point { x, y: from.at.y },
                Point { x, y: to.at.y },
                base,
            ]);
            4
        }
        None => {
            let side = if to.at.y < from.at.y { 1.0 } else { -1.0 };
            let lane = to.at.y + side * metrics.row_height / 2.0;
            points = [
                from.at,
                Point { x: leave, y: from.at.y },
                Point { x: leave, y: lane },
                Point { x: approach, y: lane },
                Point { x: approach, y: to.at.y },
                base,
            ];
            6
        }
    };
    let half = metrics.arrow_width / 2.0;
    let arrow =
        [to.at, Point { x: base.x, y: base.y - half }, Point { x: base.x, y: base.y + half }];
    Route { points, len, arrow }
}
