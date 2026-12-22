//! The task list beside the timeline, and its column titles.

use gtk::gdk::RGBA;
use model::{SyncState, Task};
use timeline::{Item, Row, cell_date};
use ui_kit::paint::{self, TextStyle};
use ui_kit::{color, format, places};

use super::pen::{Pen, Shape};
use super::plan::error_text;
use super::{Progress, progress, status_color};
use crate::chart::{Chart, Column};

/// Width of the triangle that opens a row, with its space.
const EXPANDER: f64 = 13.0;

pub fn header(pen: &Pen<'_>, chart: &Chart) {
    let frame = &chart.frame;
    let (palette, height) = (&pen.palette, frame.header);
    let middle = (height * 0.72).round();
    pen.clip(0.0, 0.0, frame.split, height, || {
        pen.rect(0.0, 0.0, frame.split, height, palette.view_bg);
        let title = |text: &str, x: f64| {
            pen.text(text, TextStyle::SmallBold, palette.dim, x, middle);
        };
        title("Title", 8.0);
        for (column, x, _) in &frame.columns {
            // The avatars speak for themselves, and the title would not fit above them.
            if *column != Column::Assignee {
                title(column.title(), *x);
            }
        }
        pen.rect(0.0, height - 1.0, frame.split, 1.0, pen.separator(false));
    });
    pen.rect(frame.split - 1.0, 0.0, 1.0, frame.height, pen.separator(false));
}

pub fn draw(pen: &Pen<'_>, chart: &Chart) {
    let frame = &chart.frame;
    pen.clip(0.0, frame.header, frame.split, frame.height - frame.header, || {
        for at in chart.scene().rows.clone() {
            if let Some(row) = chart.row(at) {
                let middle = chart.row_y(at) + (chart.metrics.row_height / 2.0).floor();
                self::row(pen, chart, row, middle);
            }
        }
    });
}

fn row(pen: &Pen<'_>, chart: &Chart, row: &Row, middle: f64) {
    let (palette, frame) = (&pen.palette, &chart.frame);
    let mut x = chart.indent(row);
    if row.expandable {
        let (shape, width) = if row.collapsed { (Shape::Closed, 6.0) } else { (Shape::Open, 7.0) };
        pen.shape(shape, 7.0, x + 4.0 - width / 2.0, middle - 3.0, palette.dim);
    }
    x += EXPANDER;
    let task = row.task().and_then(|id| chart.plan.task(id));
    let mut end = frame.title_width() - 8.0;
    let mut title_color = palette.fg;
    match (row.item, task) {
        (_, Some(task)) => {
            let status = status_color(chart, palette, task);
            let area = pen.area(x, middle - 4.0, paint::SWATCH.into(), paint::SWATCH.into());
            pen.round_rect(area, 3.0, status);
            if row.context || progress(chart, task) == Progress::Closed {
                title_color = palette.dim;
            }
            x += 17.0;
            end -= sync_mark(pen, task, end, middle);
        }
        (Item::Folder(id), _) => {
            let folder = chart.plan.catalog().folders.get(&id);
            let icon = folder.map_or("folder-symbolic", |f| places::icon(&f.kind));
            pen.icon(icon, 14.0, x - 2.0, middle - 7.0, palette.dim);
            x += 17.0;
        }
        (Item::Task(_), None) => {}
    }
    let style = if row.expandable { TextStyle::Bold } else { TextStyle::Body };
    if end - x > 8.0 {
        pen.put(&pen.line(chart.title(row.item), style, end - x, title_color), x, middle);
    }

    for (column, x, width) in &frame.columns {
        cell(pen, chart, row, task, (*column, *x, *width), middle);
    }
}

/// Edits that are not in Wrike yet, or that need the user. Returns the space it takes.
fn sync_mark(pen: &Pen<'_>, task: &Task, end: f64, middle: f64) -> f64 {
    match task.sync {
        SyncState::Synced => 0.0,
        SyncState::Pending => {
            pen.shape(Shape::Dot, 6.0, end - 7.0, middle - 3.0, pen.palette.dim);
            14.0
        }
        SyncState::NeedsAttention => {
            let error = pen.palette.error;
            let mark = pen.line("!", TextStyle::SmallBold, 0.0, color::text_on(error));
            pen.shape(Shape::Dot, 14.0, end - 14.0, middle - 7.0, error);
            pen.put(&mark, end - 7.0 - mark.width / 2.0, middle);
            20.0
        }
    }
}

fn cell(
    pen: &Pen<'_>,
    chart: &Chart,
    row: &Row,
    task: Option<&Task>,
    (column, x, width): (Column, f64, f64),
    middle: f64,
) {
    let palette = &pen.palette;
    let text = |text: &str, color: RGBA| {
        pen.put(&pen.line(text, TextStyle::Body, width - 4.0, color), x, middle);
    };
    let milestone = task.is_some_and(|t| t.schedule.is_milestone());
    match column {
        Column::Assignee => {
            let people = task.map_or(&[][..], |t| &t.assignees);
            let known = |id| chart.plan.catalog().contacts.get(id);
            let mut people = people.iter().filter_map(known);
            let Some(first) = people.next() else { return };
            let size = f64::from(paint::AVATAR);
            pen.avatar(first, x, middle - size / 2.0);
            let more = people.count();
            if more > 0 {
                let more = format!("+{more}");
                pen.text(&more, TextStyle::Small, palette.dim, x + size + 2.0, middle);
            }
        }
        Column::Start => {
            if let Some((start, _)) = chart.span_of(row).filter(|_| !milestone) {
                text(&cell_date(start, chart.today), palette.dim);
            }
        }
        Column::Due => {
            if let Some((_, due)) = chart.span_of(row) {
                let late = task.is_some_and(|t| chart.days_late(t).is_some());
                let color = if late { error_text(pen) } else { palette.dim };
                text(&cell_date(due, chart.today), color);
            }
        }
        Column::Days => {
            if milestone {
                let size = 10.0;
                pen.shape(Shape::Diamond, size, x, middle - size / 2.0, palette.dim);
            } else if let Some(minutes) = task.and_then(|t| t.schedule.duration()) {
                text(&format::days_number(minutes), palette.dim);
            } else if let (None, Some((start, due))) = (task, chart.span_of(row)) {
                let days = chart.plan.calendar().days(false).count(start, due);
                text(&days.to_string(), palette.dim);
            }
        }
    }
}
