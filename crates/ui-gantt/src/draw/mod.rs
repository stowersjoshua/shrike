//! What each layer looks like. Positions come from `timeline`; this only chooses colors.

mod front;
mod list;
mod pen;
mod plan;

use std::collections::HashSet;

use gtk::gdk::RGBA;
use jiff::civil::Date;
use model::{LinkId, StatusGroup, Task, TaskId};
use timeline::{Point, Rect, RowId};
use ui_kit::Palette;
use ui_kit::color;
use ui_kit::paint::TextStyle;

pub use pen::{Ink, Pen};

use crate::canvas::Layer;
use crate::chart::Chart;

/// Corner radius of a bar.
const RADIUS: f32 = 5.0;

/// What is marked on the chart, beyond the plan itself.
#[derive(Clone, Debug, Default)]
pub struct Marks {
    pub selected: HashSet<TaskId>,
    /// The row that keys act on.
    pub cursor: Option<RowId>,
    /// Where a selection with Shift begins.
    pub range_from: Option<RowId>,
    pub hover_row: Option<usize>,
    pub link: Option<LinkId>,
    /// Where the pointer is on the canvas.
    pub pointer: Option<Point>,
    /// A message that stays for a moment, such as why a link is not possible.
    pub note: Option<(Vec<String>, Point)>,
}

pub fn layer(layer: Layer, pen: &Pen<'_>, chart: &Chart, marks: &Marks) {
    if chart.frame.width < 1.0 {
        return;
    }
    match layer {
        Layer::Base => base(pen, chart),
        Layer::Tint => tint(pen, chart, marks),
        Layer::Plan => plan::draw(pen, chart),
        Layer::Today => today(pen, chart),
        Layer::List => list::draw(pen, chart),
        Layer::Header => {
            list::header(pen, chart);
            dates(pen, chart);
        }
        Layer::Front => front::draw(pen, chart, marks),
    }
}

/// Runs `draw` in the timeline below its header.
fn in_timeline(pen: &Pen<'_>, chart: &Chart, draw: impl FnOnce(f64, f64)) {
    let (width, height) = chart.frame.view();
    let (x, y) = (chart.frame.split, chart.frame.header);
    pen.clip(x, y, width, height, || draw(x, y));
}

/// The part of a bar that is worth drawing. A task can be decades long, which at the largest
/// scale is millions of pixels with a hundred thousand dashes around them.
fn near_view(chart: &Chart, bar: Rect) -> Rect {
    const MARGIN: f64 = 100.0;
    // By whole dashes, so that they stay where they are while the bar scrolls.
    let cut = |beyond: f64| ((beyond - MARGIN).max(0.0) / pen::DASHES).floor() * pen::DASHES;
    let (left, right) = (cut(-bar.x), cut(bar.right() - chart.frame.view().0));
    Rect { x: bar.x + left, width: bar.width - left - right, ..bar }
}

fn base(pen: &Pen<'_>, chart: &Chart) {
    let palette = &pen.palette;
    in_timeline(pen, chart, |left, top| {
        let (width, height) = chart.frame.view();
        for (from, to) in timeline::days_off(chart.scale, width, chart.plan.calendar()) {
            pen.rect(left + from, top, to - from, height, palette.offtime);
        }
        let grid = pen.separator(true);
        for cell in &chart.header().bottom {
            pen.rect(left + cell.x, top, 1.0, height, grid);
        }
    });
    let frame = &chart.frame;
    pen.clip(0.0, frame.header, frame.width, frame.height - frame.header, || {
        for row in chart.scene().rows.clone() {
            let bottom = chart.row_y(row + 1) - 1.0;
            pen.rect(0.0, bottom, frame.width, 1.0, pen.separator(false));
        }
    });
}

fn tint(pen: &Pen<'_>, chart: &Chart, marks: &Marks) {
    let frame = &chart.frame;
    let height = chart.metrics.row_height - 1.0;
    pen.clip(0.0, frame.header, frame.width, frame.height - frame.header, || {
        for at in chart.scene().rows.clone() {
            let Some(row) = chart.row(at) else { continue };
            let selected = row.task().is_some_and(|task| marks.selected.contains(&task));
            if selected || marks.cursor == Some(row.id) {
                pen.rect(0.0, chart.row_y(at), frame.width, height, pen.palette.selected);
            } else if marks.hover_row == Some(at) {
                pen.rect(0.0, chart.row_y(at), frame.width, height, pen.palette.hover);
            }
        }
    });
}

fn today(pen: &Pen<'_>, chart: &Chart) {
    let x = timeline::today_x(chart.scale, chart.today);
    in_timeline(pen, chart, |left, top| {
        pen.rect(left + x - 1.0, top, 2.0, chart.frame.view().1, pen.palette.today);
    });
}

fn dates(pen: &Pen<'_>, chart: &Chart) {
    let palette = &pen.palette;
    let (width, _) = chart.frame.view();
    let (left, height) = (chart.frame.split, chart.frame.header);
    let (upper, lower) = ((height * 0.32).round(), (height * 0.76).round());
    let today_x = timeline::today_x(chart.scale, chart.today);
    let badge = pen.line("Today", TextStyle::SmallBold, 0.0, color::text_on(palette.today));
    let badge_width = badge.width + 12.0;
    // The badge would cover the date below it; where it is, it says the same.
    let covered = today_x - badge_width / 2.0 - 3.0..today_x + badge_width / 2.0 + 3.0;
    pen.clip(left, 0.0, width, height, || {
        pen.rect(left, 0.0, width, height, palette.view_bg);
        let dates = chart.header();
        for cell in &dates.top {
            pen.rect(left + cell.x, 0.0, 1.0, height, pen.separator(true));
            pen.text(&cell.text, TextStyle::SmallBold, palette.fg, left + cell.text_x, upper);
        }
        for cell in &dates.bottom {
            let from = height * 0.55;
            pen.rect(left + cell.x, from, 1.0, height - from, pen.separator(true));
            let text = pen.line(&cell.text, TextStyle::Small, 0.0, palette.dim);
            if cell.text_x > covered.end || cell.text_x + text.width < covered.start {
                pen.put(&text, left + cell.text_x, lower);
            }
        }
        pen.rect(left, height - 1.0, width, 1.0, pen.separator(false));
        let tall = (badge.height + 1.0).min(height * 0.42).round();
        let area = pen.area(
            left + today_x - badge_width / 2.0,
            lower - (tall / 2.0).round(),
            badge_width,
            tall,
        );
        pen.rect(left + today_x - 1.0, lower, 2.0, height - lower, palette.today);
        pen.round_rect(area, 9.0, palette.today);
        pen.put(&badge, left + today_x - badge.width / 2.0, lower);
    });
}

/// How far a task is, for its bar and its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Progress {
    Open,
    /// Completed or canceled.
    Closed,
}

fn progress(chart: &Chart, task: &Task) -> Progress {
    match chart.plan.catalog().status_group(task.status) {
        StatusGroup::Completed | StatusGroup::Canceled => Progress::Closed,
        _ => Progress::Open,
    }
}

fn status_color(chart: &Chart, palette: &Palette, task: &Task) -> RGBA {
    let status = chart.plan.catalog().statuses.get(&task.status);
    palette.status(status.map_or(model::Color::NEUTRAL, |s| s.color))
}

/// The bar of a task that is done steps back, but stays visible.
fn bar_color(chart: &Chart, palette: &Palette, task: &Task) -> RGBA {
    let color = status_color(chart, palette, task);
    match progress(chart, task) {
        Progress::Open => color,
        Progress::Closed => {
            let faded = if palette.high_contrast { 0.75 } else { 0.5 };
            color::over(color::alpha(color, faded), palette.view_bg)
        }
    }
}

/// For the narrow columns of the list: "Jan 28", or "12/28/25" where the year is in doubt.
fn cell_date(date: Date, today: Date) -> String {
    let near = (timeline::day_number(date) - timeline::day_number(today)).abs() < 180;
    date.strftime(if near { "%b %-d" } else { "%-m/%-d/%y" }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_of_decades_is_drawn_only_around_the_view() {
        let plan = timeline::Plan::new(model::TaskSet::default(), std::sync::Arc::default());
        let mut chart = Chart::new(plan, jiff::civil::date(2027, 1, 18));
        chart.set_size(1_200.0, 800.0);
        let (width, _) = chart.frame.view();
        let bar = |x: f64, width: f64| Rect { x, y: 10.0, width, height: 20.0 };
        for x in [-3_000_000.0, -1_234.5, 50.0] {
            let long = bar(x, 4_000_000.0);
            let drawn = near_view(&chart, long);
            assert!(drawn.width < width + 250.0, "{drawn:?}");
            assert!(drawn.x == long.x || drawn.x < -50.0);
            assert!(drawn.right() > width + 50.0);
            // The dashes stay where they are.
            let cut = (drawn.x - long.x) / pen::DASHES;
            assert!((cut - cut.round()).abs() < 1e-6);
        }
        let short = bar(-90.0, 300.0);
        assert_eq!(near_view(&chart, short), short);
    }
}
