//! What is under the pointer.

use model::{LinkId, TaskId};

use crate::{BarKind, End, Item, Metrics, Point, Rect, Rows, Scene, Viewport};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hit {
    /// The dot beside a bar that a new link is dragged from.
    Handle {
        row: usize,
        task: TaskId,
        end: End,
    },
    /// The start or finish of a bar, for resizing.
    Edge {
        row: usize,
        task: TaskId,
        end: End,
    },
    /// The bar itself.
    Bar {
        row: usize,
        item: Item,
    },
    Link(LinkId),
    /// The pointer to a bar that is out of view.
    Signpost {
        row: usize,
        item: Item,
    },
    /// A row, but nothing in it.
    Row(usize),
    /// Below the last row.
    Empty,
}

impl Hit {
    pub fn row(self) -> Option<usize> {
        match self {
            Self::Handle { row, .. }
            | Self::Edge { row, .. }
            | Self::Bar { row, .. }
            | Self::Signpost { row, .. }
            | Self::Row(row) => Some(row),
            Self::Link(_) | Self::Empty => None,
        }
    }
}

/// Between a bar and its handle.
const HANDLE_SPACE: f64 = 4.0;

/// The zones of a bar from left to right: handle, edge, body, edge, handle. On a short bar the
/// body keeps a usable width and pushes the others outwards, beyond the drawn bar.
pub(crate) struct Zones {
    /// Outer limits of the body, then of the edges.
    body: (f64, f64),
    edges: (f64, f64),
    /// Centers of the handles.
    pub handles: (f64, f64),
}

impl Zones {
    pub fn of(kind: BarKind, rect: Rect, metrics: &Metrics) -> Self {
        let middle = rect.middle_x();
        let edge = if kind == BarKind::Task { metrics.edge } else { 0.0 };
        let half = (rect.width / 2.0 - edge).max(metrics.min_target / 2.0).max(0.0);
        let body = (middle - half, middle + half);
        let edges = ((body.0 - edge).min(rect.x), (body.1 + edge).max(rect.right()));
        let gap = metrics.handle_radius + HANDLE_SPACE;
        Self { body, edges, handles: (edges.0 - gap, edges.1 + gap) }
    }
}

/// Finds the topmost thing at `at`. Uses the scene that was drawn, so it always agrees with it.
pub fn hit_test(scene: &Scene, rows: &Rows, view: Viewport, metrics: &Metrics, at: Point) -> Hit {
    let row = ((at.y + view.scroll) / metrics.row_height).floor();
    let row = (row >= 0.0 && row < rows.len() as f64).then_some(row as usize);

    let signpost = row.and_then(|row| scene.signpost(row));
    if let Some(signpost) = signpost.filter(|signpost| signpost.takes(at.x)) {
        return Hit::Signpost { row: signpost.row, item: signpost.item };
    }
    // What reacts around a bar must not be found where only the bar is out of view.
    for bar in scene.bars.iter().filter(|b| signpost.is_none() && Some(b.row) == row) {
        let reach = bar.rect.height.max(metrics.min_target).min(metrics.row_height) / 2.0;
        if (at.y - bar.rect.middle()).abs() > reach {
            continue;
        }
        let zones = Zones::of(bar.kind, bar.rect, metrics);
        if at.x >= zones.body.0 && at.x <= zones.body.1 {
            return Hit::Bar { row: bar.row, item: bar.item };
        }
        let Some(task) = bar.task() else { continue };
        if at.x >= zones.edges.0 && at.x <= zones.edges.1 {
            let end = if at.x < bar.rect.middle_x() { End::Start } else { End::Finish };
            return match bar.kind {
                BarKind::Task => Hit::Edge { row: bar.row, task, end },
                _ => Hit::Bar { row: bar.row, item: bar.item },
            };
        }
        let near = |p: Option<Point>| {
            p.is_some_and(|p| (p.x - at.x).abs() <= metrics.handle_radius + HANDLE_SPACE)
        };
        for (handle, end) in bar.handles.into_iter().zip([End::Start, End::Finish]) {
            if near(handle) {
                return Hit::Handle { row: bar.row, task, end };
            }
        }
    }

    let near = scene.links.iter().map(|link| {
        let points = link.route.points();
        let line = points.windows(2).map(|w| distance(at, w[0], w[1]));
        (line.fold(distance(at, link.route.tip(), points[points.len() - 1]), f64::min), link.link)
    });
    let near = near.filter(|(d, _)| *d <= metrics.link_reach);
    if let Some((_, link)) = near.min_by(|a, b| a.0.total_cmp(&b.0)) {
        return Hit::Link(link);
    }
    row.map_or(Hit::Empty, Hit::Row)
}

/// From a point to a horizontal or vertical piece of line.
fn distance(p: Point, a: Point, b: Point) -> f64 {
    let x = p.x.clamp(a.x.min(b.x), a.x.max(b.x));
    let y = p.y.clamp(a.y.min(b.y), a.y.max(b.y));
    (p.x - x).hypot(p.y - y)
}
