//! Where everything goes on screen.

use std::ops::Range;

use jiff::civil::Date;
use model::{LinkId, LinkKind, TaskId};

use crate::hit::Zones;
use crate::signpost::{Around, Wanted, signposts};
use crate::{
    Days, End, Item, Port, Preview, Route, Row, Rows, Scale, Side, Signpost, Span, route, today_x,
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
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

    pub fn middle(&self) -> f64 {
        self.y + self.height / 2.0
    }

    pub fn middle_x(&self) -> f64 {
        self.x + self.width / 2.0
    }
}

/// Sizes in pixels, chosen by the widget to suit its density and font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub row_height: f64,
    pub bar_height: f64,
    pub summary_height: f64,
    /// Width and height of the diamond.
    pub milestone: f64,
    /// Bars never get narrower than this.
    pub min_bar_width: f64,
    /// Space between a bar and its label.
    pub label_gap: f64,
    /// How far a link line leaves a bar before it turns.
    pub link_stub: f64,
    pub arrow_length: f64,
    pub arrow_width: f64,
    pub handle_radius: f64,
    /// Width of the zone for resizing, at each end of a bar.
    pub edge: f64,
    /// The least width that moves a bar, and the least height that reacts to the pointer.
    pub min_target: f64,
    /// The pointer catches a link line within this distance.
    pub link_reach: f64,
    /// Movement that turns a click into a drag.
    pub drag_threshold: f64,
    /// Dragging this close to a side scrolls.
    pub scroll_edge: f64,
    /// Average width of a character in the header.
    pub letter_width: f64,
    pub label_padding: f64,
}

impl Metrics {
    pub const COMPACT: Self = Self {
        row_height: 28.0,
        bar_height: 16.0,
        summary_height: 9.0,
        milestone: 16.0,
        min_bar_width: 3.0,
        label_gap: 9.0,
        link_stub: 7.0,
        arrow_length: 6.0,
        arrow_width: 7.0,
        handle_radius: 4.0,
        edge: 6.0,
        min_target: 14.0,
        link_reach: 5.0,
        drag_threshold: 5.0,
        scroll_edge: 32.0,
        letter_width: 7.0,
        label_padding: 4.0,
    };
    pub const COMFORTABLE: Self =
        Self { row_height: 36.0, bar_height: 20.0, milestone: 18.0, ..Self::COMPACT };
}

impl Default for Metrics {
    fn default() -> Self {
        Self::COMPACT
    }
}

/// The drawing area without its header. Horizontal scrolling is part of the [`Scale`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
    /// How far the rows are scrolled down.
    pub scroll: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BarKind {
    Task,
    Milestone,
    Summary,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarShape {
    pub row: usize,
    pub item: Item,
    pub kind: BarKind,
    /// For a milestone, the square around the diamond.
    pub rect: Rect,
    /// Left edge and vertical middle of the text beside the bar, clear of the link handle.
    pub label: Point,
    /// Centers of the dots at the start and the finish that a new link is dragged from.
    pub handles: [Option<Point>; 2],
    /// A project's own start and end.
    pub ticks: [Option<f64>; 2],
    /// Left and right edge of the subtasks, if they reach beyond the task's own dates.
    pub spill: Option<(f64, f64)>,
    /// Drawn at the dates of the preview, not the current ones.
    pub preview: bool,
}

impl BarShape {
    pub fn task(&self) -> Option<TaskId> {
        match self.item {
            Item::Task(id) => Some(id),
            Item::Folder(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkShape {
    pub link: LinkId,
    pub kind: LinkKind,
    /// The dates contradict the link. During a drag, the dates of the preview decide.
    pub conflict: bool,
    pub route: Route,
    /// Where the line makes room for a signpost, in the rows of the predecessor and the successor:
    /// from and to which `x` it is not drawn.
    pub gaps: [Option<(f64, f64)>; 2],
}

impl LinkShape {
    /// The gap in the piece of line between these two points, if it has one.
    pub fn gap_at(&self, a: Point, b: Point) -> Option<(f64, f64)> {
        let is_level = (a.y - b.y).abs() < 0.5;
        let rows = [self.route.start().y, self.route.tip().y];
        let in_row = |(gap, y): (Option<(f64, f64)>, f64)| gap.filter(|_| (a.y - y).abs() < 0.5);
        self.gaps.into_iter().zip(rows).filter(|_| is_level).find_map(in_row)
    }
}

/// Everything in view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub rows: Range<usize>,
    pub bars: Vec<BarShape>,
    pub links: Vec<LinkShape>,
    /// For rows whose bar is out of view, from top to bottom.
    pub signposts: Vec<Signpost>,
}

impl Scene {
    pub fn signpost(&self, row: usize) -> Option<&Signpost> {
        let at = self.signposts.binary_search_by_key(&row, |signpost| signpost.row).ok()?;
        self.signposts.get(at)
    }
}

/// Lays out what is in view. Rows and links outside of it cost next to nothing.
pub fn layout(
    rows: &Rows,
    scale: Scale,
    view: Viewport,
    metrics: &Metrics,
    today: Date,
    preview: Option<&Preview>,
) -> Scene {
    let visible = rows.in_view(view.scroll, view.height, metrics.row_height);
    let placer = Placer { scale, view, metrics, preview };
    let bars = visible.clone().filter_map(|at| placer.bar(at, rows.get(at)?)).collect();

    let mut links = Vec::new();
    let mut rows_of_links = Vec::new();
    for line in rows.lines() {
        let (from, to) = (line.from as usize, line.to as usize);
        if from.max(to) < visible.start || from.min(to) >= visible.end {
            continue;
        }
        let (Some(a), Some(b)) = (rows.get(from), rows.get(to)) else { continue };
        let (from_end, to_end) = ends(line.kind);
        let Some(a) = placer.port(from, a, from_end) else { continue };
        let Some(b) = placer.port(to, b, to_end) else { continue };
        let route = route(a, b, metrics);
        let (left, top, right, bottom) = route.bounds();
        if right >= 0.0 && left <= view.width && bottom >= 0.0 && top <= view.height {
            links.push(LinkShape {
                link: line.link,
                kind: line.kind,
                conflict: preview.and_then(|p| p.conflict(line.link)).unwrap_or(line.conflict),
                route,
                gaps: [None; 2],
            });
            rows_of_links.push([from, to]);
        }
    }

    let wanted: Vec<Wanted> =
        visible.clone().filter_map(|at| placer.out_of_view(at, rows.get(at)?)).collect();
    let today_x = today_x(scale, today);
    let around = Around { width: view.width, metrics, today, today_x };
    let signposts = signposts(&wanted, &links, &around);
    let mut scene = Scene { rows: visible, bars, links, signposts };
    if !scene.signposts.is_empty() {
        for (at, rows) in rows_of_links.into_iter().enumerate() {
            let gaps = rows.map(|row| {
                scene.signpost(row).map(|signpost| (signpost.rect.x, signpost.rect.right()))
            });
            scene.links[at].gaps = gaps;
        }
    }
    scene
}

/// The predecessor's and the successor's end that a kind of link joins.
pub(crate) fn ends(kind: LinkKind) -> (End, End) {
    match kind {
        LinkKind::FinishToStart => (End::Finish, End::Start),
        LinkKind::StartToStart => (End::Start, End::Start),
        LinkKind::FinishToFinish => (End::Finish, End::Finish),
        LinkKind::StartToFinish => (End::Start, End::Finish),
    }
}

struct Placer<'a> {
    scale: Scale,
    view: Viewport,
    metrics: &'a Metrics,
    preview: Option<&'a Preview>,
}

impl Placer<'_> {
    fn bar(&self, at: usize, row: &Row) -> Option<BarShape> {
        let (span, preview) = self.span(row)?;
        let (kind, rect) = self.place(at, span);
        let x = |day: i32| self.scale.x_of(f64::from(day));
        let spill = (row.task().is_some())
            .then(|| row.inner.filter(|inner| !span.days().contains(*inner)))
            .flatten()
            .map(|Days { start, end }| (x(start), x(end)));

        let zones = Zones::of(kind, rect, self.metrics);
        let middle = rect.middle();
        let dot = |x: f64| Point { x, y: middle };
        let handles = match kind {
            BarKind::Task => [Some(dot(zones.handles.0)), Some(dot(zones.handles.1))],
            // A milestone has no start, so only its finish can be linked.
            BarKind::Milestone => [None, Some(dot(zones.handles.1))],
            BarKind::Summary => [None, None],
        };
        let label = dot(match handles[1] {
            Some(handle) => handle.x + self.metrics.handle_radius,
            None => rect.right(),
        } + self.metrics.label_gap / 2.0);

        let ticks = [row.project.0.map(x), row.project.1.map(x)];
        let tick_in_view =
            ticks.into_iter().flatten().any(|x| (-1.0..=self.view.width + 1.0).contains(&x));
        if self.side(row, rect).is_some() && !tick_in_view {
            return None;
        }
        Some(BarShape {
            row: at,
            item: row.item,
            kind,
            rect,
            label,
            handles,
            ticks,
            spill,
            preview,
        })
    }

    /// Where the bar of a row is if nothing of it is on screen.
    fn side(&self, row: &Row, rect: Rect) -> Option<Side> {
        /// Less than this is nothing.
        const VISIBLE: f64 = 1.0;
        let (mut left, mut right) = (rect.x, rect.right());
        // The line for subtasks beyond the dates of their parent belongs to its bar.
        if let Some(inner) = row.inner.filter(|_| row.expandable && row.task().is_some()) {
            left = left.min(self.scale.x_of(f64::from(inner.start)));
            right = right.max(self.scale.x_of(f64::from(inner.end)));
        }
        if right < VISIBLE {
            Some(Side::Before)
        } else if left > self.view.width - VISIBLE {
            Some(Side::After)
        } else {
            None
        }
    }

    fn out_of_view(&self, at: usize, row: &Row) -> Option<Wanted> {
        let (span, _) = self.span(row)?;
        let (_, rect) = self.place(at, span);
        let side = self.side(row, rect)?;
        Some(Wanted { row: at, item: row.item, side, days: span.days(), middle: rect.middle() })
    }

    /// Where a link meets the bar of a row, in view or not.
    fn port(&self, at: usize, row: &Row, end: End) -> Option<Port> {
        let (span, _) = self.span(row)?;
        let (_, rect) = self.place(at, span);
        let x = match end {
            End::Start => rect.x,
            End::Finish => rect.right(),
        };
        Some(Port { at: Point { x, y: rect.middle() }, end })
    }

    fn span(&self, row: &Row) -> Option<(Span, bool)> {
        let moved = row.task().zip(self.preview).and_then(|(task, p)| p.schedule(task));
        match moved {
            Some(schedule) => Some((Span::of(schedule)?, true)),
            None => Some((row.span?, false)),
        }
    }

    fn place(&self, at: usize, span: Span) -> (BarKind, Rect) {
        let m = self.metrics;
        let days = span.days();
        let (x, end) =
            (self.scale.x_of(f64::from(days.start)), self.scale.x_of(f64::from(days.end)));
        let middle = (at as f64 + 0.5) * m.row_height - self.view.scroll;
        let centered =
            |x: f64, width: f64, height: f64| Rect { x, y: middle - height / 2.0, width, height };
        let width = (end - x).max(m.min_bar_width);
        match span {
            Span::Bar(_) => (BarKind::Task, centered(x, width, m.bar_height)),
            Span::Summary(_) => (BarKind::Summary, centered(x, width, m.summary_height)),
            Span::Milestone(_) => {
                let left = f64::midpoint(x, end) - m.milestone / 2.0;
                (BarKind::Milestone, centered(left, m.milestone, m.milestone))
            }
        }
    }
}
