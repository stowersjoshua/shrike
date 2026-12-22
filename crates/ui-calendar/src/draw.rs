//! Painting weeks, bars and milestones.

use gtk::gdk::RGBA;
use gtk::graphene::{Point, Rect as Area, Size};
use gtk::prelude::*;
use gtk::{gsk, pango};
use model::{Catalog, SyncState};
use ui_kit::paint::{self, TextCache, TextStyle};
use ui_kit::{Palette, color, format};

use crate::canvas::Mode;
use crate::layout::{Day, Grid, Rect, Week, WeekLayout, column_of, first_day, week_of};
use crate::plan::{Entry, Plan};

const RADIUS: f32 = 5.0;
/// Between the end of a bar and its text.
const PADDING: f64 = 7.0;
/// The mark of an overdue task.
const BADGE: f64 = 12.0;
const DIAMOND: f64 = 9.5;
const AVATAR: f64 = 18.0;

/// What everything is painted with.
pub struct Brush<'a> {
    pub widget: &'a gtk::Widget,
    pub text: &'a TextCache,
    pub palette: &'a Palette,
    pub catalog: &'a Catalog,
    pub plan: &'a Plan,
    pub grid: &'a Grid,
    pub mode: Mode,
}

/// The shape of a bar: where it is, and which of its ends are real.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    pub rect: Rect,
    pub begins: bool,
    pub ends: bool,
}

impl Shape {
    fn rounded(&self, grow: f64) -> gsk::RoundedRect {
        let corner = |round| if round { RADIUS + grow as f32 } else { 0.0 };
        let (left, right) = (corner(self.begins), corner(self.ends));
        let size = |radius| Size::new(radius, radius);
        let bounds = area(Rect {
            x: self.rect.x - grow,
            y: self.rect.y - grow,
            width: self.rect.width + 2.0 * grow,
            height: self.rect.height + 2.0 * grow,
        });
        gsk::RoundedRect::new(bounds, size(left), size(right), size(right), size(left))
    }
}

pub fn area(rect: Rect) -> Area {
    paint::pixel_rect(rect.x, rect.y, rect.width, rect.height)
}

impl Brush<'_> {
    fn line(&self, text: &str, width: f64, style: TextStyle) -> pango::Layout {
        self.text.line(self.widget, text, width as i32, style)
    }

    fn put(&self, to: &gtk::Snapshot, text: &pango::Layout, x: f64, y: f64, color: RGBA) -> f64 {
        self.text.draw(to, text, (x as f32, y as f32), color).into()
    }

    fn title_style(&self) -> TextStyle {
        if self.mode == Mode::Week { TextStyle::Body } else { TextStyle::Small }
    }

    /// One week with its top at zero. Nothing in it depends on the selection, the pointer or the
    /// scroll position, so it is painted once and kept.
    pub fn week(&self, to: &gtk::Snapshot, week: Week, layout: &WeekLayout) {
        // Pretend that this week is at the top.
        let grid = Grid { scroll: f64::from(week) * self.grid.row, ..*self.grid };
        let brush = Brush { grid: &grid, ..*self };
        brush.days(to, week);
        for segment in &layout.shown {
            let entry = &self.plan.entries[segment.span];
            let rect = grid.bar(week, segment);
            brush.task(to, entry, Shape { rect, begins: segment.begins, ends: segment.ends });
        }
        for day in first_day(week)..first_day(week + 1) {
            let count = layout.more[column_of(day)];
            if count > 0 {
                let rect = grid.more(day, layout);
                let text = if rect.width < 64.0 { format!("+{count}") } else { more_text(count) };
                let text = self.line(&text, rect.width - 2.0 * PADDING, TextStyle::Small);
                let middle = rect.y + rect.height / 2.0;
                self.put(to, &text, rect.x + 3.0 + PADDING, middle, self.palette.dim);
            }
        }
    }

    fn days(&self, to: &gtk::Snapshot, week: Week) {
        let (grid, plan, palette) = (self.grid, self.plan, self.palette);
        let work = plan.calendar.days(false);
        let dates: Vec<_> =
            (first_day(week)..first_day(week + 1)).map(|day| (day, plan.days.date(day))).collect();
        let fill = |x: f64, y: f64, width: f64, height: f64, color: RGBA| {
            to.append_color(&color, &paint::pixel_rect(x, y, width, height));
        };
        for (column, (day, date)) in dates.iter().enumerate() {
            let cell = grid.day(*day);
            if !work.is_working(*date) {
                fill(cell.x, 0.0, cell.width, grid.row, palette.offtime);
            }
            if *day == plan.today {
                fill(cell.x, 0.0, cell.width, grid.row, color::alpha(palette.today, 0.07));
            }
            if column > 0 {
                fill(cell.x, 0.0, 1.0, grid.row, palette.line);
            }
        }
        // A step in a stronger line separates two months.
        let strong = palette.faint;
        let top = |from: usize, until: usize, color| {
            let (x, right) = (grid.column(from), grid.column(until));
            fill(x, 0.0, right - x, 1.0, color);
        };
        let begins = dates.iter().position(|(_, date)| date.day() == 1);
        let above = plan.days.date(first_day(week) - 7);
        let above_begins = (0..7).find(|n| model::calendar::add_days(above, *n).day() == 1);
        // The month that began in the week above ends its first row here.
        let from_above = above_begins.unwrap_or(0) as usize;
        top(0, 7, palette.line);
        top(0, from_above, strong);
        if let Some(column) = begins {
            top(column, 7, strong);
            if column > 0 {
                fill(grid.column(column), 0.0, 1.0, grid.row, strong);
            }
        }
        for (day, date) in dates {
            let cell = grid.day(day);
            let middle = grid.metrics.head / 2.0 + 1.0;
            let is_first = date.day() == 1;
            let text =
                if is_first { date.strftime("%b %-d").to_string() } else { date.day().to_string() };
            let is_today = day == plan.today;
            let style = if is_first || is_today { TextStyle::SmallBold } else { TextStyle::Small };
            let text = self.line(&text, cell.width - 8.0, style);
            let mut x = cell.x + 3.0 + PADDING;
            let color = if is_today {
                let (width, height) = text.pixel_size();
                let height = f64::from(height) + 2.0;
                let width = (f64::from(width) + 12.0).max(height);
                x -= 6.0;
                let pill = paint::pixel_rect(x, middle - height / 2.0, width, height);
                paint::fill(to, pill, height as f32 / 2.0, palette.today);
                x += (width - f64::from(text.pixel_size().0)) / 2.0;
                color::text_on(palette.today)
            } else if is_first {
                palette.fg
            } else {
                self.palette.dim
            };
            self.put(to, &text, x, middle, color);
        }
    }

    /// A bar, or the diamond of a milestone.
    pub fn task(&self, to: &gtk::Snapshot, entry: &Entry, shape: Shape) {
        if entry.schedule.is_milestone() {
            self.milestone(to, entry, shape.rect);
        } else {
            self.bar(to, entry, shape);
        }
    }

    fn bar(&self, to: &gtk::Snapshot, entry: &Entry, shape: Shape) {
        let palette = self.palette;
        let status = palette.status(entry.color);
        // A parent spans its subtasks and is often long, so it is lighter than they are.
        // The others look like the bars of the Gantt chart.
        let strength = match (entry.is_parent, entry.is_closed) {
            (true, _) => 0.2,
            (false, true) if palette.high_contrast => 0.75,
            (false, true) => 0.5,
            (false, false) => 1.0,
        };
        // Solid, or the lines between the days would cross the text.
        let fill = color::over(color::alpha(status, strength), palette.view_bg);
        let rounded = shape.rounded(0.0);
        to.push_rounded_clip(&rounded);
        to.append_color(&fill, rounded.bounds());
        to.pop();
        if entry.is_parent {
            let (left, right) = (f32::from(shape.begins), f32::from(shape.ends));
            to.append_border(&rounded, &[1.0, right, 1.0, left], &[status; 4]);
        }
        let text = if entry.is_parent { palette.fg } else { color::text_on(fill) };
        self.label(to, entry, shape.rect, shape.rect.x + PADDING, text);
    }

    fn milestone(&self, to: &gtk::Snapshot, entry: &Entry, rect: Rect) {
        let mut status = self.palette.status(entry.color);
        if entry.is_closed {
            status = color::alpha(status, 0.5);
        }
        let x = rect.x + PADDING / 2.0 + DIAMOND * 0.7;
        self.diamond(to, x, rect.y + rect.height / 2.0, status);
        let text = if entry.is_closed { self.palette.dim } else { self.palette.fg };
        self.label(to, entry, rect, x + DIAMOND * 0.7 + 4.0, text);
    }

    fn diamond(&self, to: &gtk::Snapshot, x: f64, y: f64, color: RGBA) {
        to.save();
        to.translate(&Point::new(x as f32, y as f32));
        to.rotate(45.0);
        let half = DIAMOND as f32 / 2.0;
        paint::fill(to, Area::new(-half, -half, 2.0 * half, 2.0 * half), 1.5, color);
        to.restore();
    }

    /// The title from `x` on, and the marks at the end.
    fn label(&self, to: &gtk::Snapshot, entry: &Entry, rect: Rect, x: f64, color: RGBA) {
        let middle = rect.y + rect.height / 2.0;
        let mut right = rect.right() - 4.0;
        if entry.is_overdue && right - x > BADGE - 4.0 {
            right -= BADGE;
            self.overdue(to, right, middle - BADGE / 2.0);
            right -= 2.0;
        }
        if self.mode == Mode::Week {
            for contact in entry.people.iter().take(2).rev() {
                let Some(contact) = self.catalog.contacts.get(contact) else { continue };
                if right - x < 3.0 * AVATAR {
                    break;
                }
                right -= AVATAR;
                let at = (right.round() as f32, (middle - AVATAR / 2.0).round() as f32);
                paint::avatar(to, &self.widget.pango_context(), at, AVATAR as f32, contact);
                right -= 3.0;
            }
        }
        // Not in Wrike yet.
        if entry.sync != SyncState::Synced && right - x > 30.0 {
            right -= 6.0;
            let dot = paint::pixel_rect(right, middle - 2.5, 5.0, 5.0);
            paint::fill(to, dot, 2.5, color);
            right -= 3.0;
        }
        if right - x >= 12.0 {
            let title = self.line(&entry.title, right - x, self.title_style());
            self.put(to, &title, x, middle, color);
        }
    }

    /// A round exclamation mark, because color alone does not tell everyone.
    fn overdue(&self, to: &gtk::Snapshot, x: f64, y: f64) {
        let (x, y) = (x.round() as f32, y.round() as f32);
        let size = BADGE as f32;
        let around = Area::new(x - 1.0, y - 1.0, size + 2.0, size + 2.0);
        paint::fill(to, around, size / 2.0 + 1.0, self.palette.view_bg);
        paint::fill(to, Area::new(x, y, size, size), size / 2.0, self.palette.error);
        let mark = color::text_on(self.palette.error);
        to.append_color(&mark, &Area::new(x + 5.0, y + 2.5, 2.0, 4.5));
        to.append_color(&mark, &Area::new(x + 5.0, y + 8.0, 2.0, 2.0));
    }

    /// Around the selected bars.
    pub fn ring(&self, to: &gtk::Snapshot, shape: Shape, color: RGBA) {
        let rounded = shape.rounded(1.5);
        let width = 1.5;
        let left = if shape.begins { width } else { 0.0 };
        let right = if shape.ends { width } else { 0.0 };
        to.append_border(&rounded, &[width, right, width, left], &[color; 4]);
    }

    pub fn hover(&self, to: &gtk::Snapshot, shape: Shape) {
        let rounded = shape.rounded(0.0);
        to.push_rounded_clip(&rounded);
        to.append_color(&color::alpha(self.palette.fg, 0.12), rounded.bounds());
        to.pop();
    }

    /// Fades a bar that is being dragged away.
    pub fn fade(&self, to: &gtk::Snapshot, shape: Shape) {
        let rounded = shape.rounded(0.0);
        to.push_rounded_clip(&rounded);
        to.append_color(&color::alpha(self.palette.view_bg, 0.65), rounded.bounds());
        to.pop();
    }

    /// A bar at its new place, above everything else.
    pub fn ghost(&self, to: &gtk::Snapshot, entry: &Entry, shape: Shape) {
        let rounded = shape.rounded(0.0);
        to.append_outset_shadow(&rounded, &color::alpha(RGBA::BLACK, 0.35), 0.0, 2.0, 0.0, 6.0);
        to.push_rounded_clip(&rounded);
        to.append_color(&self.palette.view_bg, rounded.bounds());
        to.pop();
        self.task(to, entry, shape);
        self.ring(to, shape, self.palette.accent);
    }

    /// Days that a drag covers.
    pub fn tint(&self, to: &gtk::Snapshot, first: Day, last: Day) {
        let weeks = self.grid.weeks();
        let first = first.max(first_day(*weeks.start()));
        let last = last.min(first_day(*weeks.end()) + 6);
        for week in week_of(first)..=week_of(last) {
            let (from, until) = (first.max(first_day(week)), last.min(first_day(week) + 6));
            let (from, until) = (self.grid.day(from), self.grid.day(until));
            let rect = Rect { width: until.right() - from.x, ..from };
            to.append_color(&self.palette.selected, &area(rect));
        }
    }

    /// A few words next to the pointer.
    pub fn note(&self, to: &gtk::Snapshot, text: &str, (x, y): (f64, f64)) {
        // A reason is a whole sentence, which gets a second line on a phone's width.
        let text = self.line(text, -1.0, TextStyle::SmallBold).copy();
        let most = (self.grid.width - 30.0).max(60.0) as i32;
        if text.pixel_size().0 > most {
            text.set_width(most * pango::SCALE);
        }
        let (width, height) = text.pixel_size();
        let (width, height) = (f64::from(width) + 18.0, f64::from(height) + 8.0);
        let x = (x + 14.0).min(self.grid.width - width - 6.0).max(6.0);
        let above = y - height - 14.0;
        let y = if above < 4.0 { y + 20.0 } else { above };
        let rect = paint::pixel_rect(x, y, width, height);
        let rounded = gsk::RoundedRect::from_rect(rect, 7.0);
        to.append_outset_shadow(&rounded, &color::alpha(RGBA::BLACK, 0.3), 0.0, 2.0, 0.0, 8.0);
        let back = color::over(self.palette.card_bg, self.palette.window_bg);
        paint::fill(to, rect, 7.0, back);
        paint::outline(to, rect, 7.0, 1.0, self.palette.line);
        self.put(to, &text, x + 9.0, y + height / 2.0, self.palette.fg);
    }

    /// The day the keyboard is on. Only its first line if the cursor is on a task of that day,
    /// so that nothing crosses the bars.
    pub fn focus(&self, to: &gtk::Snapshot, day: Day, whole: bool) {
        let cell = self.grid.day(day);
        let height = if whole { cell.height } else { self.grid.metrics.head };
        let rect = Rect {
            x: cell.x + 1.0,
            y: cell.y + 1.0,
            width: cell.width - 1.0,
            height: height - 1.0,
        };
        paint::outline(to, area(rect), 4.0, 2.0, self.palette.accent);
    }
}

pub fn more_text(count: usize) -> String {
    format!("+{count} more")
}

/// A task in words: "Shoreline drift model", then "In Review · Jan 14 → Jan 28 · 11 days · overdue".
pub fn facts(entry: &Entry, plan: &Plan) -> String {
    let today = plan.days.date(plan.today);
    let mut facts = vec![entry.status.clone(), format::schedule(&entry.schedule, today)];
    if entry.is_overdue {
        facts.push("overdue".into());
    }
    match entry.sync {
        SyncState::Synced => {}
        SyncState::Pending => facts.push("not in Wrike yet".into()),
        SyncState::NeedsAttention => facts.push("needs a decision".into()),
    }
    facts.join(" · ")
}
