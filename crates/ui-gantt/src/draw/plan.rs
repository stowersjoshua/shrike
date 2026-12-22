//! Links, bars and labels.

use gtk::gdk::RGBA;
use timeline::{BarKind, BarShape, Item, LinkShape, Point, Rect, Scene};
use ui_kit::color;
use ui_kit::paint::TextStyle;

use super::pen::{Pen, Shape, alpha};
use super::{Progress, RADIUS, bar_color, in_timeline, near_view, progress};
use crate::chart::Chart;

/// The longest title beside a bar, in pixels at the usual text size.
const TITLE: f64 = 260.0;
/// Between the edge of a bar and the title inside it.
const INSET: f64 = 8.0;

pub fn draw(pen: &Pen<'_>, chart: &Chart) {
    let scene = chart.scene();
    in_timeline(pen, chart, |left, top| {
        links(pen, chart, &scene, left, top, |_| true);
        for bar in &scene.bars {
            self::bar(pen, chart, bar, left, top);
        }
        for bar in &scene.bars {
            label(pen, chart, bar, left, top);
        }
        for shape in scene.links.iter().filter(|l| l.conflict) {
            badge(pen, chart, shape, left, top);
        }
    });
}

/// Draws the links that `which` picks.
pub fn links(
    pen: &Pen<'_>,
    chart: &Chart,
    scene: &Scene,
    left: f64,
    top: f64,
    which: impl Fn(&LinkShape) -> bool,
) {
    let critical =
        |link: &LinkShape| chart.critical().is_some_and(|path| path.is_critical_link(link.link));
    let palette = &pen.palette;
    let links = || scene.links.iter().filter(|link| which(link));
    // What matters goes on top where lines cross.
    for shape in links().filter(|l| !l.conflict && !critical(l)) {
        link(pen, shape, left, top, link_color(pen), 1.0);
    }
    for shape in links().filter(|l| !l.conflict && critical(l)) {
        link(pen, shape, left, top, palette.critical, 2.0);
    }
    for shape in links().filter(|l| l.conflict) {
        link(pen, shape, left, top, palette.error, 2.0);
    }
}

/// Opaque, so that the corners of a line are not darker than the rest.
pub fn link_color(pen: &Pen<'_>) -> RGBA {
    color::over(alpha(pen.palette.fg, 0.45), pen.palette.view_bg)
}

/// Size of the mark for a contradiction, with the gap around it.
pub const BADGE: f64 = 17.0;

/// Where a link that the dates contradict is marked, on the canvas.
pub fn badge_at(chart: &Chart, shape: &LinkShape, left: f64, top: f64) -> Option<Point> {
    let length = |p: &[Point]| (p[0].y - p[1].y).abs();
    let upright = shape.route.points().windows(2).filter(|p| (p[0].x - p[1].x).abs() < 0.5);
    let longest = upright.max_by(|a, b| length(a).total_cmp(&length(b)))?;
    let &[a, b] = longest else { return None };
    // Between two rows, where it covers no bar, and on the part of the line that is in view.
    let height = chart.frame.view().1;
    let (from, to) = (a.y.min(b.y).max(0.0), a.y.max(b.y).min(height));
    let row = chart.metrics.row_height;
    let between = ((f64::midpoint(from, to) + chart.scroll) / row).round() * row - chart.scroll;
    Some(Point { x: left + a.x, y: top + between - 1.0 })
}

/// Marks a link that the dates contradict. A color alone would not be enough.
pub fn badge(pen: &Pen<'_>, chart: &Chart, shape: &LinkShape, left: f64, top: f64) {
    let Some(Point { x, y }) = badge_at(chart, shape, left, top) else { return };
    let error = pen.palette.error;
    let mark = pen.line("!", TextStyle::SmallBold, 0.0, color::text_on(error));
    let (size, around) = (BADGE - 3.0, BADGE);
    let ground = pen.palette.view_bg;
    pen.shape(Shape::Dot, around, x - around / 2.0, y - around / 2.0, ground);
    pen.shape(Shape::Dot, size, x - size / 2.0, y - size / 2.0, error);
    pen.put(&mark, x - mark.width / 2.0, y);
}

pub fn link(pen: &Pen<'_>, link: &LinkShape, left: f64, top: f64, color: RGBA, width: f64) {
    route(pen, link, left, top, color, width);
    if link.gaps[1].is_some() {
        return; // The tip is out of view, behind the pointer to its bar.
    }
    let [tip, back, below] = link.route.arrow;
    let size = below.y - back.y;
    let shape = if tip.x > back.x { Shape::ArrowRight } else { Shape::ArrowLeft };
    let x = if tip.x > back.x { tip.x - size * 0.86 } else { tip.x };
    pen.shape(shape, size, left + x, top + tip.y - size / 2.0, color);
}

/// Horizontal and vertical lines as rectangles, which stay sharp and cost nothing.
fn route(pen: &Pen<'_>, link: &LinkShape, left: f64, top: f64, color: RGBA, width: f64) {
    let half = width / 2.0;
    let line = |a: Point, b: Point| {
        let (x, y) = (pen.snap(left + a.x.min(b.x) - half), pen.snap(top + a.y.min(b.y) - half));
        let (across, down) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        pen.rect(x, y, pen.snap(across) + width, pen.snap(down) + width, color);
    };
    for piece in link.route.points().windows(2) {
        let (a, b) = (piece[0], piece[1]);
        let Some((from, to)) = link.gap_at(a, b) else {
            line(a, b);
            continue;
        };
        let (first, last) = (a.x.min(b.x), a.x.max(b.x));
        for (from, to) in [(first, last.min(from)), (first.max(to), last)] {
            if from < to {
                line(Point { x: from, y: a.y }, Point { x: to, y: a.y });
            }
        }
    }
}

pub fn bar(pen: &Pen<'_>, chart: &Chart, bar: &BarShape, left: f64, top: f64) {
    let palette = &pen.palette;
    let drawn = near_view(chart, bar.rect);
    let Rect { x, y, width, height } = drawn;
    let (x, y) = (x + left, y + top);
    let row = chart.row(bar.row);
    let parent = row.is_some_and(|row| row.expandable);
    let task = bar.task().and_then(|id| chart.plan.task(id));
    let critical = bar.task().is_some_and(|t| chart.critical().is_some_and(|c| c.is_critical(t)));

    if let Some((from, to)) = bar.spill.filter(|_| parent) {
        // Subtasks outside of the parent's own dates: a thin line shows how far they reach. If a
        // filter hides all of them, the line would point at nothing.
        let middle = bar.rect.middle() + top;
        let color = summary_color(pen);
        pen.rect(left + from, middle - 0.5, to - from, 1.0, color);
        for end in [from, to] {
            pen.rect(left + end.min(to - 1.0), middle - 3.0, 1.0, 6.0, color);
        }
    }
    match (bar.kind, task) {
        (BarKind::Milestone, Some(task)) => {
            pen.shape(Shape::Diamond, width, x, y, bar_color(chart, palette, task));
        }
        (BarKind::Task, Some(task)) if !parent => {
            pen.round_rect(pen.area(x, y, width, height), RADIUS, bar_color(chart, palette, task));
        }
        _ => {
            let color = if critical { palette.critical } else { summary_color(pen) };
            bracket(pen, drawn, left, top, color);
        }
    }
    for tick in bar.ticks.into_iter().flatten() {
        // The dates of the project itself.
        let middle = bar.rect.middle() + top;
        pen.rect(left + tick - 1.0, middle - 7.0, 2.0, 14.0, palette.fg);
    }

    if critical && !parent {
        match bar.kind {
            BarKind::Milestone => {
                let size = width + 6.0;
                pen.shape(Shape::Diamond, size, x - 3.0, y - 3.0, palette.critical);
                pen.shape(Shape::Diamond, width + 2.0, x - 1.0, y - 1.0, palette.view_bg);
                if let Some(task) = task {
                    let color = bar_color(chart, palette, task);
                    pen.shape(Shape::Diamond, width - 2.0, x + 1.0, y + 1.0, color);
                }
            }
            _ => pen.ring(pen.area(x, y, width, height), 1.0, RADIUS, 1.5, palette.critical),
        }
    }
}

fn summary_color(pen: &Pen<'_>) -> RGBA {
    color::over(alpha(pen.palette.fg, 0.55), pen.palette.view_bg)
}

/// A beam with a tip at each end, for everything that contains other rows.
fn bracket(pen: &Pen<'_>, bar: Rect, left: f64, top: f64, color: RGBA) {
    let (beam, tip) = (5.0, 5.0);
    let y = pen.snap(top + bar.middle() - 5.0);
    let (x, end) = (pen.snap(left + bar.x), pen.snap(left + bar.right()));
    pen.rect(x, y, end - x, beam, color);
    if end - x >= 2.0 * tip {
        pen.shape(Shape::TipLeft, tip, x, y + beam, color);
        pen.shape(Shape::TipRight, tip, end - tip, y + beam, color);
    }
}

/// The title, who does it, and how late it is. Inside the bar if the title fits there.
pub fn label(pen: &Pen<'_>, chart: &Chart, bar: &BarShape, left: f64, top: f64) {
    let palette = &pen.palette;
    let middle = bar.rect.middle() + top;
    let faded = |closed: bool| if closed { palette.dim } else { palette.fg };
    let mut x = left + bar.label.x;
    let Item::Task(id) = bar.item else {
        return; // The list names folders, and their bars are only the sum of the tasks.
    };
    let Some(task) = chart.plan.task(id) else { return };
    let closed = progress(chart, task) == Progress::Closed;
    let parent = chart.row(bar.row).is_some_and(|row| row.expandable);
    if let Some((_, to)) = bar.spill.filter(|_| parent) {
        x = x.max(left + to + INSET); // The thin line would cross out the title.
    }

    let mut inside = false;
    if bar.kind == BarKind::Task && !parent && bar.rect.width > 40.0 {
        let color = color::text_on(bar_color(chart, palette, task));
        let title = pen.line(&task.title, TextStyle::Small, TITLE * chart.frame.text, color);
        let room = bar.rect.width - 2.0 * INSET;
        inside = title.width <= room;
        if inside {
            // Stays in view while the start of the bar is scrolled out.
            let at = bar.rect.x.max(0.0).min(bar.rect.right() - 2.0 * INSET - title.width);
            pen.put(&title, left + at + INSET, middle);
        }
    }
    let gap = 7.0;
    if !inside {
        let title =
            pen.line(&task.title, TextStyle::Small, TITLE * chart.frame.text, faded(closed));
        pen.put(&title, x, middle);
        x += title.width + gap;
    }
    if bar.kind == BarKind::Task {
        let people = timeline::bar_label(&chart.plan, id);
        if !people.is_empty() {
            x += pen.text(&people, TextStyle::Small, palette.dim, x, middle) + gap;
        }
    }
    if let Some(days) = chart.days_late(task) {
        let late = format!("{} late", ui_kit::format::count(days as usize, "day"));
        pen.text(&late, TextStyle::SmallBold, error_text(pen), x, middle);
    }
}

/// The error color, readable as small text.
pub fn error_text(pen: &Pen<'_>) -> RGBA {
    color::readable(pen.palette.error, pen.palette.view_bg, 4.5)
}
