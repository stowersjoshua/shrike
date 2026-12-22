//! The pointers to bars that are out of view. Quiet, because in an old plan every row has one.

use timeline::{Hit, Side, Signpost};
use ui_kit::paint::TextStyle;

use super::pen::{Pen, Shape, alpha};
use super::{RADIUS, in_timeline};
use crate::chart::Chart;

pub fn draw(pen: &Pen<'_>, chart: &Chart) {
    // Whoever drags something looks for a place for it, and needs nothing to click.
    if chart.interaction.is_dragging() {
        return;
    }
    let hovered = match chart.interaction.hover() {
        Some(Hit::Signpost { row, .. }) => Some(row),
        _ => None,
    };
    in_timeline(pen, chart, |left, top| {
        for signpost in &chart.scene().signposts {
            self::signpost(pen, signpost, hovered == Some(signpost.row), left, top);
        }
    });
}

pub fn signpost(pen: &Pen<'_>, signpost: &Signpost, is_hovered: bool, left: f64, top: f64) {
    let palette = &pen.palette;
    let color = if is_hovered { palette.fg } else { palette.dim };
    if is_hovered {
        let rect = signpost.rect;
        let area = pen.area(left + rect.x, top + rect.y, rect.width, rect.height);
        pen.round_rect(area, RADIUS, alpha(palette.fg, 0.1));
        if palette.high_contrast {
            ui_kit::paint::outline(pen.snapshot, area, RADIUS, 1.0, palette.line);
        }
    }
    let arrow = signpost.arrow;
    let shape = match signpost.side {
        Side::Before => Shape::ArrowLeft,
        Side::After => Shape::ArrowRight,
    };
    pen.shape(shape, arrow.height, left + arrow.x, top + arrow.y, color);
    if !signpost.text.is_empty() {
        let text = pen.line(&signpost.text, TextStyle::Small, 0.0, color);
        pen.put(&text, left + signpost.text_x(text.width), top + signpost.rect.middle());
    }
}
