//! What follows the pointer and the keys. Redrawn often, so it draws only what is marked.

use gtk::gdk::RGBA;
use gtk::graphene;
use gtk::gsk;
use gtk::prelude::*;
use timeline::{
    BarKind, BarShape, End, Hit, Item, LinkShape, Point, Preview, Rect, Role, Scene, Signpost,
};
use ui_kit::color;
use ui_kit::paint::TextStyle;

use super::pen::{Pen, Shape, alpha};
use super::{Marks, RADIUS, in_timeline, near_view, plan, signposts};
use crate::chart::Chart;

pub fn draw(pen: &Pen<'_>, chart: &Chart, marks: &Marks) {
    let preview = chart.preview();
    in_timeline(pen, chart, |left, top| {
        let scene = chart.live();
        match preview {
            Some(preview) if preview.link.is_none() => {
                veil(pen, chart, marks, preview, left, top);
                moved(pen, chart, preview, &scene, left, top);
            }
            _ => {}
        }
        selection(pen, chart, marks, &scene, left, top);
        links(pen, chart, marks, &scene, left, top);
        if preview.is_none() {
            handles(pen, chart, &scene, left, top);
        }
        if let Some(preview) = preview {
            linking(pen, chart, preview, &scene, left, top);
        }
        hint(pen, chart, marks, left);
    });
    if let Some(preview) = preview {
        span_in_header(pen, chart, preview);
    }
    focus(pen, chart, marks);
    note(pen, chart, marks);
}

fn area(pen: &Pen<'_>, rect: Rect, left: f64, top: f64) -> graphene::Rect {
    pen.area(rect.x + left, rect.y + top, rect.width, rect.height)
}

/// Fades the old place of everything that moves. The layer with the plan is not drawn again;
/// instead the rows in question are painted over, with only a trace of the old bar.
fn veil(pen: &Pen<'_>, chart: &Chart, marks: &Marks, preview: &Preview, left: f64, top: f64) {
    let scene = chart.scene();
    let moves = |bar: &&BarShape| bar.task().is_some_and(|t| preview.schedule(t).is_some());
    for link in scene.links.iter().filter(|l| preview.conflict(l.link).is_some()) {
        plan::link(pen, link, left, top, color::alpha(pen.palette.view_bg, 0.8), 2.0);
    }
    let still = |link: &LinkShape| preview.conflict(link.link).is_none();
    let repaint = |x: f64, y: f64, width: f64, height: f64| {
        pen.clip(x, y, width, height, || {
            pen.rect(x, y, width, height, pen.palette.view_bg);
            super::base(pen, chart);
            super::tint(pen, chart, marks);
            super::today(pen, chart);
            plan::links(pen, chart, &scene, left, top, still);
        });
    };
    // The marks of links that move stood between two rows, of which one may stay as it is.
    for link in scene.links.iter().filter(|l| l.conflict && !still(l)) {
        let Some(at) = plan::badge_at(chart, link, left, top) else { continue };
        let (x, y) = (at.x - plan::BADGE / 2.0 - 1.0, at.y - plan::BADGE / 2.0 - 1.0);
        let size = plan::BADGE + 2.0;
        repaint(x, y, size, size);
        pen.clip(x, y, size, size, || {
            for bar in scene.bars.iter().filter(|bar| !moves(bar)) {
                let (above, below) = (bar.rect.y + top, bar.rect.bottom() + top);
                if above < y + size && below > y {
                    plan::bar(pen, chart, bar, left, top);
                    plan::label(pen, chart, bar, left, top);
                }
            }
        });
    }
    let mut rows: Vec<usize> = scene.bars.iter().filter(moves).map(|bar| bar.row).collect();
    rows.extend(moved_signposts(&scene, preview).map(|signpost| signpost.row));
    rows.sort_unstable();
    // Neighbors are painted together: a whole chain can move.
    for run in rows.chunk_by(|a, b| a + 1 >= *b) {
        let (Some(first), Some(last)) = (run.first(), run.last()) else { continue };
        let y = chart.row_y(*first);
        repaint(left, y, chart.frame.view().0, chart.row_y(last + 1) - y);
    }
    pen.snapshot.push_opacity(0.3);
    for bar in scene.bars.iter().filter(moves) {
        plan::bar(pen, chart, bar, left, top);
    }
    pen.snapshot.pop();
    for link in scene.links.iter().filter(|l| l.conflict && still(l)) {
        plan::badge(pen, chart, link, left, top);
    }
}

/// Pointers to bars that move but are out of view.
fn moved_signposts<'a>(
    scene: &'a Scene,
    preview: &'a Preview,
) -> impl Iterator<Item = &'a Signpost> {
    scene.signposts.iter().filter(|signpost| match signpost.item {
        Item::Task(task) => preview.schedule(task).is_some(),
        Item::Folder(_) => false,
    })
}

/// Everything that moves, at its new place.
fn moved(pen: &Pen<'_>, chart: &Chart, preview: &Preview, scene: &Scene, left: f64, top: f64) {
    for link in scene.links.iter().filter(|l| preview.conflict(l.link).is_some()) {
        if link.conflict {
            plan::link(pen, link, left, top, pen.palette.error, 2.0);
        } else if preview.room(link.link).is_some() {
            plan::link(pen, link, left, top, pen.palette.accent, 2.0);
        } else {
            plan::link(pen, link, left, top, plan::link_color(pen), 1.0);
        }
    }
    let dashed = |bar: &BarShape| {
        let shape = area(pen, near_view(chart, bar.rect), left, top).inset_r(-2.0, -2.0);
        pen.dashes(shape, RADIUS + 1.0, 1.5, pen.palette.fg);
    };
    for bar in &scene.bars {
        let Some(task) = bar.task() else { continue };
        let role = preview.change_of(task).filter(|c| c.from != c.to).map(|c| c.role);
        match role {
            Some(Role::Dragged | Role::Selected | Role::Chain) => {
                plan::bar(pen, chart, bar, left, top);
                plan::label(pen, chart, bar, left, top);
            }
            // Only our guess of what Wrike will do.
            Some(Role::Estimate) => {
                pen.snapshot.push_opacity(0.6);
                plan::bar(pen, chart, bar, left, top);
                plan::label(pen, chart, bar, left, top);
                pen.snapshot.pop();
                dashed(bar);
            }
            None if preview.may_move().binary_search(&task).is_ok() => dashed(bar),
            None => {}
        }
        if role.is_some_and(|r| r != Role::Estimate) {
            outline(pen, chart, bar, left, top, pen.palette.accent);
        }
    }
    for link in scene.links.iter().filter(|l| l.conflict && preview.conflict(l.link).is_some()) {
        plan::badge(pen, chart, link, left, top);
    }
    if !chart.interaction.is_dragging() {
        for signpost in moved_signposts(scene, preview) {
            signposts::signpost(pen, signpost, false, left, top);
        }
    }
}

fn outline(pen: &Pen<'_>, chart: &Chart, bar: &BarShape, left: f64, top: f64, color: RGBA) {
    if bar.kind == BarKind::Milestone {
        // A square ring around a diamond would look like another kind of thing.
        let area = area(pen, bar.rect, left, top);
        let build = gsk::PathBuilder::new();
        let (x, y, reach) = (area.center().x(), area.center().y(), area.width() / 2.0 + 3.0);
        build.move_to(x, y - reach);
        build.line_to(x + reach, y);
        build.line_to(x, y + reach);
        build.line_to(x - reach, y);
        build.close();
        pen.snapshot.append_stroke(&build.to_path(), &gsk::Stroke::new(1.5), &color);
    } else {
        pen.ring(area(pen, near_view(chart, bar.rect), left, top), 1.0, RADIUS, 1.5, color);
    }
}

fn selection(pen: &Pen<'_>, chart: &Chart, marks: &Marks, scene: &Scene, left: f64, top: f64) {
    let bars = scene.bars.iter().filter(|b| !b.preview);
    for bar in bars.filter(|b| b.task().is_some_and(|t| marks.selected.contains(&t))) {
        outline(pen, chart, bar, left, top, pen.palette.fg);
    }
}

fn links(pen: &Pen<'_>, chart: &Chart, marks: &Marks, scene: &Scene, left: f64, top: f64) {
    let hovered = match chart.interaction.hover() {
        Some(Hit::Link(link)) => Some(link),
        _ => None,
    };
    for shape in &scene.links {
        if marks.link == Some(shape.link) {
            plan::link(pen, shape, left, top, pen.palette.accent, 2.0);
        } else if hovered == Some(shape.link) {
            plan::link(pen, shape, left, top, pen.palette.fg, 2.0);
        }
    }
}

/// The dots that links are dragged from, and grips where a bar can be resized.
fn handles(pen: &Pen<'_>, chart: &Chart, scene: &Scene, left: f64, top: f64) {
    let Some(hover) = chart.interaction.hover() else { return };
    let (Hit::Bar { row, .. } | Hit::Edge { row, .. } | Hit::Handle { row, .. }) = hover else {
        return;
    };
    let Some(bar) = scene.bars.iter().find(|b| b.row == row && b.task().is_some()) else {
        return;
    };
    let under_pointer = match hover {
        Hit::Handle { end, .. } => Some(end),
        _ => None,
    };
    dots(pen, chart, bar, under_pointer, left, top);
    if bar.kind == BarKind::Task && bar.rect.width > 24.0 {
        let (y, height) = (top + bar.rect.middle() - 4.0, 8.0);
        let grip = alpha(pen.palette.fg, 0.55);
        for x in [bar.rect.x + 3.0, bar.rect.right() - 5.0] {
            pen.rect(left + x, y, 2.0, height, grip);
        }
    }
}

/// Both ends of a bar that a link can have. The one in use has the accent color.
fn dots(pen: &Pen<'_>, chart: &Chart, bar: &BarShape, in_use: Option<End>, left: f64, top: f64) {
    for (dot, end) in bar.handles.into_iter().zip([End::Start, End::Finish]) {
        if let Some(dot) = dot {
            let color = if in_use == Some(end) { pen.palette.accent } else { pen.palette.dim };
            handle(pen, dot, chart.metrics.handle_radius, left, top, color);
        }
    }
}

fn handle(pen: &Pen<'_>, at: Point, radius: f64, left: f64, top: f64, color: RGBA) {
    let size = radius * 2.0;
    let (x, y) = (left + at.x - radius, top + at.y - radius);
    pen.shape(Shape::Dot, size + 4.0, x - 2.0, y - 2.0, pen.palette.view_bg);
    pen.shape(Shape::Dot, size, x, y, color);
    pen.shape(Shape::Dot, size - 3.0, x + 1.5, y + 1.5, pen.palette.view_bg);
}

/// The line from a handle to the pointer, and the bar it would reach.
fn linking(pen: &Pen<'_>, chart: &Chart, preview: &Preview, scene: &Scene, left: f64, top: f64) {
    let Some(link) = preview.link else { return };
    let color = match link.verdict {
        Some(Err(_)) => pen.palette.error,
        _ => pen.palette.accent,
    };
    if let Some((task, end)) = link.target {
        for bar in scene.bars.iter().filter(|b| b.task() == Some(task)) {
            outline(pen, chart, bar, left, top, color);
            // So that another end than the start can be aimed at.
            dots(pen, chart, bar, Some(end), left, top);
        }
    }
    let [from, to] = link.line;
    let build = gsk::PathBuilder::new();
    build.move_to((left + from.x) as f32, (top + from.y) as f32);
    build.line_to((left + to.x) as f32, (top + to.y) as f32);
    pen.snapshot.append_stroke(&build.to_path(), &gsk::Stroke::new(2.0), &color);
    pen.shape(Shape::Dot, 8.0, left + from.x - 4.0, top + from.y - 4.0, color);
    pen.shape(Shape::Dot, 8.0, left + to.x - 4.0, top + to.y - 4.0, color);
}

/// Nothing shows that a row without a bar can be dragged on, so say it.
fn hint(pen: &Pen<'_>, chart: &Chart, marks: &Marks, left: f64) {
    let Some(Hit::Row(at)) = chart.interaction.hover() else { return };
    let unscheduled = chart.task_of(at).is_some_and(|t| t.schedule.span().is_none());
    if let (true, Some(pointer)) = (unscheduled && marks.note.is_none(), marks.pointer) {
        let middle = chart.row_y(at) + (chart.metrics.row_height / 2.0).floor();
        let line = pen.line("Drag to set dates", TextStyle::Small, 0.0, pen.palette.dim);
        let latest = chart.frame.width - line.width - 8.0;
        pen.put(&line, (pointer.x + 14.0).min(latest).max(left + 8.0), middle);
    }
}

/// The days that the changed task will cover, marked below the dates.
fn span_in_header(pen: &Pen<'_>, chart: &Chart, preview: &Preview) {
    let Some(change) = preview.change_of(preview.task) else { return };
    let Some(span) = timeline::Span::of(&change.to) else { return };
    let (left, (width, _)) = (chart.frame.split, chart.frame.view());
    let days = span.days();
    let from = chart.scale.x_of(f64::from(days.start)).clamp(0.0, width);
    let to = chart.scale.x_of(f64::from(days.end)).clamp(0.0, width);
    let y = chart.frame.header - 3.0;
    pen.rect(left + from, y, to - from, 3.0, pen.palette.accent);
}

fn focus(pen: &Pen<'_>, chart: &Chart, marks: &Marks) {
    if !pen.focus {
        return;
    }
    let frame = &chart.frame;
    let row = marks.cursor.and_then(|id| chart.rows.position(id));
    pen.clip(0.0, frame.header, frame.width, frame.height - frame.header, || {
        let shown = match row {
            Some(row) => {
                pen.area(0.0, chart.row_y(row), frame.split - 1.0, chart.metrics.row_height - 1.0)
            }
            // Nothing is chosen yet: the whole chart has the focus.
            None => pen.area(0.0, frame.header, frame.width, frame.height - frame.header),
        };
        ui_kit::paint::outline(pen.snapshot, shown, 4.0, 2.0, pen.palette.accent);
    });
}

/// The box beside the pointer with the new dates, or a message.
fn note(pen: &Pen<'_>, chart: &Chart, marks: &Marks) {
    let dragging = chart.interaction.preview();
    let (lines, at) = match (dragging, &marks.note) {
        (Some(preview), _) => {
            let Some(at) = marks.pointer else { return };
            (chart.explained(preview), at)
        }
        (None, Some((lines, at))) => (lines.clone(), *at),
        (None, None) => return,
    };
    let palette = &pen.palette;
    let styles = std::iter::once(TextStyle::Bold).chain(std::iter::repeat(TextStyle::Small));
    let lines: Vec<_> = lines
        .iter()
        .zip(styles)
        .map(|(text, style)| {
            let color = if style == TextStyle::Bold { palette.fg } else { palette.dim };
            pen.paragraph(text, style, 300.0 * chart.frame.text, color)
        })
        .collect();
    let Some(widest) = lines.iter().map(|l| l.width).reduce(f64::max) else { return };
    let gap = 2.0;
    let (across, down) = (10.0, 7.0);
    let height = lines.iter().map(|l| l.height + gap).sum::<f64>() - gap + 2.0 * down;
    let width = widest + 2.0 * across;
    // Above the pointer, because dependents are usually below. The dates stay in view.
    let x = (at.x + 14.0).min(chart.frame.width - width - 6.0).max(6.0);
    let above = at.y - height - chart.metrics.bar_height;
    let y = if above < chart.frame.header { at.y + 22.0 } else { above };
    let area = pen.area(x, y.max(6.0), width, height);
    let shape = gsk::RoundedRect::from_rect(area, 8.0);
    let shadow = gtk::gdk::RGBA::new(0.0, 0.0, 0.0, 0.35);
    pen.snapshot.append_outset_shadow(&shape, &shadow, 0.0, 3.0, 0.0, 10.0);
    let raised = if palette.dark { 0.12 } else { 0.0 };
    pen.round_rect(area, 8.0, color::over(alpha(palette.fg, raised), palette.view_bg));
    ui_kit::paint::outline(pen.snapshot, area, 8.0, 1.0, alpha(palette.fg, 0.2));
    let mut top = f64::from(area.y()) + down;
    for line in &lines {
        pen.put(line, f64::from(area.x()) + across, top + (line.height / 2.0).floor());
        top += line.height + gap;
    }
}
