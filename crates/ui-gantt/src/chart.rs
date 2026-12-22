//! What the chart shows and where: the state behind the canvas, without any widget.
//!
//! `timeline` decides everything about bars, links and dates. This only keeps its parts together
//! and adds the frame around them: the task list, the headers and the scroll range.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use model::{Property, Scope, Task, TaskId, ViewSettings};
use timeline::{
    BarShape, CriticalPath, Header, Input, Interaction, Item, Metrics, Plan, Point, Preview,
    Reaction, Rect, Row, RowId, RowQuery, Rows, Scale, Scene, Scroll, Splice, Stage, Viewport,
    Zoom, critical_path, date_of, day_number, header, layout,
};
use ui_kit::{Density, first_weekday};

/// The optional columns of the task list, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Assignee,
    Start,
    Due,
    Days,
}

impl Column {
    pub const ALL: [Self; 4] = [Self::Assignee, Self::Start, Self::Due, Self::Days];

    pub fn title(self) -> &'static str {
        match self {
            Self::Assignee => "Assignee",
            Self::Start => "Start",
            Self::Due => "Due",
            Self::Days => "Days",
        }
    }

    /// The column of a property, if there is one.
    pub fn showing(property: Property) -> Option<Self> {
        match property {
            Property::Assignees => Some(Self::Assignee),
            Property::Start => Some(Self::Start),
            Property::Due => Some(Self::Due),
            Property::Duration => Some(Self::Days),
            _ => None,
        }
    }

    fn width(self) -> f64 {
        match self {
            Self::Assignee => 48.0,
            Self::Start | Self::Due => 62.0,
            Self::Days => 56.0,
        }
    }

    /// Which goes first when there is no room.
    const LEAST_NEEDED: [Self; 4] = [Self::Days, Self::Start, Self::Due, Self::Assignee];
}

/// Below this the chart shows names only, or the timeline would be too small to use.
const NARROW: f64 = 700.0;
/// The list as wide as in the design, with all columns.
const SPLIT: f64 = 452.0;
/// A title narrower than this says too little; a column gives way.
const TITLE: f64 = 170.0;
/// How far each level moves the title.
const INDENT: f64 = 16.0;

/// Sizes around the timeline, in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: f64,
    pub height: f64,
    /// Width of the task list.
    pub split: f64,
    /// Height of the dates.
    pub header: f64,
    /// How much larger the text is than the one the sizes were chosen for.
    pub text: f64,
    /// Left edge and width of each shown column. The title takes what is left of them.
    pub columns: Vec<(Column, f64, f64)>,
}

impl Frame {
    /// Size of the timeline without its header.
    pub fn view(&self) -> (f64, f64) {
        ((self.width - self.split).max(1.0), (self.height - self.header).max(1.0))
    }

    pub fn title_width(&self) -> f64 {
        self.columns.first().map_or(self.split - 8.0, |c| c.1)
    }
}

/// What the user chose for the list and the timeline. Saved on this computer.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Layout {
    /// Width of the task list. `None` until the user chooses one.
    pub split: Option<f64>,
    /// Assignee, start, due and days.
    pub columns: [bool; 4],
    pub critical: bool,
    pub pixels_per_day: f64,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            split: None,
            columns: [true; 4],
            critical: false,
            pixels_per_day: Zoom::Weeks.pixels_per_day(),
        }
    }
}

/// Where something is on the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// The line between the list and the timeline.
    Split,
    ListHeader,
    List,
    Dates,
    Timeline,
}

pub struct Chart {
    pub plan: Plan,
    pub rows: Rows,
    pub scale: Scale,
    pub metrics: Metrics,
    pub frame: Frame,
    /// How far the rows are scrolled down.
    pub scroll: f64,
    pub today: Date,
    pub layout: Layout,
    pub interaction: Interaction,
    /// A change that is drawn but not in the plan: a key that is still being repeated, or an
    /// edit on its way to the store.
    held: Option<Preview>,
    critical: Option<CriticalPath>,
    /// First day of the scroll range. Kept while scrolling, so that values keep their meaning.
    pub origin: f64,
    /// Device pixels per pixel.
    pub density: f64,
    scene: RefCell<Option<Rc<Scene>>>,
    live: RefCell<Option<Rc<Scene>>>,
    header: RefCell<Option<Rc<Header>>>,
}

impl Chart {
    pub fn new(plan: Plan, today: Date) -> Self {
        let layout = Layout::default();
        let mut this = Self {
            plan,
            rows: Rows::new(),
            scale: Scale::new(layout.pixels_per_day, f64::from(day_number(today)), 0.0),
            metrics: Metrics::COMPACT,
            frame: Frame {
                width: 0.0,
                height: 0.0,
                split: 0.0,
                header: 44.0,
                text: 1.0,
                columns: Vec::new(),
            },
            scroll: 0.0,
            today,
            layout,
            interaction: Interaction::new(),
            held: None,
            critical: None,
            origin: 0.0,
            density: 1.0,
            scene: RefCell::default(),
            live: RefCell::default(),
            header: RefCell::default(),
        };
        this.arrange();
        this
    }

    // ---- Sizes ----

    /// Row height and text sizes. `line` is the height of a line of text and `letter` the width
    /// of a digit, both of the widget's font.
    pub fn set_font(&mut self, density: Density, line: f64, letter: f64) {
        let base = match density {
            Density::Compact => Metrics::COMPACT,
            Density::Comfortable => Metrics::COMFORTABLE,
        };
        // Large text makes rows taller, and bars grow with them.
        let row = f64::from(density.row_height()).max((line + 9.0).ceil());
        let grow = row / base.row_height;
        let even = |size: f64| (size * grow / 2.0).round() * 2.0;
        self.metrics = Metrics {
            row_height: row,
            // The title has to fit inside.
            bar_height: even(base.bar_height).max((line * 0.88 / 2.0).ceil() * 2.0),
            milestone: even(base.milestone),
            // The dates are drawn in small text.
            letter_width: letter * 0.85,
            ..base
        };
        self.frame.text = (line / 17.0).max(1.0);
        self.frame.header = (2.0 * (line * 0.85 + 6.0)).max(44.0).round();
        self.arrange();
    }

    pub fn set_size(&mut self, width: f64, height: f64) {
        let old = self.frame.view().0;
        let known = self.frame.width > 0.0;
        (self.frame.width, self.frame.height) = (width, height);
        self.arrange();
        if known {
            self.set_scale(self.scale.resize(old, self.frame.view().0));
        }
    }

    /// Makes the task list wider or narrower. The dates stay where they are on screen.
    pub fn set_split(&mut self, split: f64) {
        let old = self.frame.split;
        let most = (self.frame.width * 0.75).max(120.0);
        self.layout.split = Some(split.clamp(120.0, most));
        self.arrange();
        self.set_scale(self.scale.scroll_by(self.frame.split - old));
    }

    pub fn set_layout(&mut self, layout: Layout) {
        self.layout = layout;
        self.update_critical();
        self.arrange();
    }

    /// Fits the list and its columns into the width.
    fn arrange(&mut self) {
        let frame = &mut self.frame;
        let most = if frame.width < NARROW * frame.text { 0.42 } else { 0.75 };
        let wanted =
            self.layout.split.unwrap_or_else(|| (SPLIT * frame.text).min(frame.width * 0.56));
        frame.split = wanted.min(frame.width * most).round().max(0.0);

        let mut shown: Vec<Column> = Column::ALL
            .into_iter()
            .zip(self.layout.columns)
            .filter_map(|(c, on)| on.then_some(c))
            .collect();
        let room = |shown: &[Column]| {
            frame.split - shown.iter().map(|c| c.width() * frame.text).sum::<f64>()
        };
        if frame.width < NARROW * frame.text {
            shown.clear();
        }
        for least in Column::LEAST_NEEDED {
            if room(&shown) < TITLE * frame.text {
                shown.retain(|c| *c != least);
            }
        }
        let mut x = room(&shown);
        frame.columns.clear();
        for column in shown {
            let width = column.width() * frame.text;
            frame.columns.push((column, x, width));
            x += width;
        }
        self.forget();
    }

    pub fn zone(&self, x: f64, y: f64) -> Zone {
        if (x - self.frame.split).abs() <= 4.0 {
            Zone::Split
        } else if x < self.frame.split {
            if y < self.frame.header { Zone::ListHeader } else { Zone::List }
        } else if y < self.frame.header {
            Zone::Dates
        } else {
            Zone::Timeline
        }
    }

    /// From the canvas to the timeline below its header.
    pub fn to_timeline(&self, x: f64, y: f64) -> Point {
        Point { x: x - self.frame.split, y: y - self.frame.header }
    }

    pub fn view(&self) -> Viewport {
        let (width, height) = self.frame.view();
        Viewport { width, height, scroll: self.scroll }
    }

    pub fn row_at(&self, y: f64) -> Option<usize> {
        let row = ((y - self.frame.header + self.scroll) / self.metrics.row_height).floor();
        (y >= self.frame.header && row >= 0.0 && row < self.rows.len() as f64)
            .then_some(row as usize)
    }

    /// Top of a row on the canvas.
    pub fn row_y(&self, row: usize) -> f64 {
        self.frame.header + row as f64 * self.metrics.row_height - self.scroll
    }

    /// Height of all rows, with some space below the last one.
    pub fn content_height(&self) -> f64 {
        (self.rows.len() as f64 + 1.0) * self.metrics.row_height
    }

    /// To whole device pixels, so that lines stay sharp and nothing trembles while scrolling.
    pub fn snap(&self, value: f64) -> f64 {
        (value * self.density).round() / self.density
    }

    /// Left edge of the triangle of a row. Deep nesting must not push titles out of the list.
    pub fn indent(&self, row: &Row) -> f64 {
        let most = (self.frame.title_width() / 3.0 / INDENT).floor();
        6.0 + f64::from(row.depth).min(most) * INDENT
    }

    /// Whether the triangle of a row is at `x`. It reacts a little beyond its edges.
    pub fn on_expander(&self, row: &Row, x: f64) -> bool {
        let from = self.indent(row);
        row.expandable && (from - 6.0..from + 13.0).contains(&x)
    }

    // ---- Time ----

    /// Shows other dates. The left edge moves to a whole pixel of the scroll range.
    pub fn set_scale(&mut self, scale: Scale) {
        let per_day = scale.pixels_per_day();
        let value = self.snap((scale.day_at(0.0) - self.origin) * per_day);
        self.scale = Scale::new(per_day, self.origin + value / per_day, 0.0);
        self.forget();
    }

    /// Chooses the scroll range again: the plan and today with room on both sides to move things
    /// to, and in any case what is on screen.
    pub fn set_range(&mut self) -> Range<f64> {
        let width = self.frame.view().0;
        let shown = self.scale.visible(width);
        let today = f64::from(day_number(self.today));
        let plan = self.days().unwrap_or(today..today + 1.0);
        let room = (width / self.scale.pixels_per_day() / 2.0).clamp(14.0, 366.0);
        let from = (plan.start.min(today) - room).min(shown.start).floor();
        let to = (plan.end.max(today + 1.0) + room).max(shown.end).ceil();
        self.origin = from;
        self.set_scale(self.scale);
        from..to
    }

    pub fn days(&self) -> Option<Range<f64>> {
        self.rows.days().map(|d| f64::from(d.start)..f64::from(d.end))
    }

    /// Where the timeline starts when it is opened: at the beginning of the plan if that also
    /// shows today, otherwise a while before today.
    pub fn opening(&self) -> Scale {
        let width = self.frame.view().0;
        let per_day = self.scale.pixels_per_day();
        let today = f64::from(day_number(self.today)) + 0.5;
        let Some(plan) = self.days() else {
            return Scale::new(per_day, today, width / 3.0);
        };
        let from_start = Scale::new(per_day, plan.start, 22.0);
        let around_today = Scale::new(per_day, today, width / 3.0);
        let shows_both = (0.0..width * 0.7).contains(&from_start.x_of(today));
        let nothing_around_today =
            around_today.x_of(plan.end) < 0.0 || around_today.x_of(plan.start) > width;
        if shows_both || nothing_around_today { from_start } else { around_today }
    }

    pub fn header(&self) -> Rc<Header> {
        self.header
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(header(self.scale, self.frame.view().0, &self.metrics, first_weekday()))
            })
            .clone()
    }

    // ---- Content ----

    /// Lists the rows again and keeps the topmost visible one where it is.
    pub fn refresh(&mut self, scope: Scope, settings: &ViewSettings, zone: &TimeZone) -> Splice {
        let height = self.metrics.row_height;
        let first = (self.scroll / height).floor().max(0.0) as usize;
        let rest = self.scroll - first as f64 * height;
        let above: Vec<RowId> =
            self.rows.as_slice().iter().skip(first).take(200).map(|r| r.id).collect();

        let query =
            RowQuery { scope, settings, today: self.today, zone, first_weekday: first_weekday() };
        let splice = self.rows.refresh(&self.plan, &query);
        if !splice.is_empty() && self.scroll > 0.0 {
            // The first row that is still there decides.
            let kept = above
                .iter()
                .enumerate()
                .find_map(|(at, id)| self.rows.position(*id).map(|now| now as f64 - at as f64));
            if let Some(top) = kept {
                self.scroll = (top * height + rest).max(0.0);
            }
        }
        self.critical = None;
        self.update_critical();
        self.clamp_scroll();
        self.forget();
        splice
    }

    pub fn clamp_scroll(&mut self) {
        let lowest = (self.content_height() - self.frame.view().1).max(0.0);
        self.scroll = self.snap(self.scroll.clamp(0.0, lowest));
    }

    pub fn set_scroll(&mut self, scroll: f64) {
        self.scroll = self.snap(scroll);
        self.forget();
    }

    /// Scrolls as little as possible to show a row.
    pub fn reveal_row(&mut self, row: usize) {
        let (height, view) = (self.metrics.row_height, self.frame.view().1);
        let top = row as f64 * height;
        // One more row on each side, to see where the next key leads.
        let margin = height.min((view - height).max(0.0) / 2.0);
        self.scroll = self.scroll.min(top - margin).max(top + height + margin - view);
        self.clamp_scroll();
        self.forget();
    }

    pub fn set_critical(&mut self, on: bool) {
        self.layout.critical = on;
        self.update_critical();
    }

    fn update_critical(&mut self) {
        if self.layout.critical && self.critical.is_none() {
            self.critical = Some(critical_path(&self.plan));
        }
    }

    /// The critical path, if it is shown.
    pub fn critical(&self) -> Option<&CriticalPath> {
        self.critical.as_ref().filter(|_| self.layout.critical)
    }

    pub fn row(&self, row: usize) -> Option<&Row> {
        self.rows.get(row)
    }

    pub fn task_of(&self, row: usize) -> Option<&Task> {
        self.plan.task(self.rows.get(row)?.task()?)
    }

    pub fn title(&self, item: Item) -> &str {
        match item {
            Item::Task(id) => self.plan.task(id).map_or("", |t| &t.title),
            Item::Folder(id) => {
                self.plan.catalog().folders.get(&id).map_or("", |f| f.title.as_str())
            }
        }
    }

    /// Whole days since an active task was due. `None` if it is not late.
    pub fn days_late(&self, task: &Task) -> Option<i64> {
        let active = self.plan.catalog().status_group(task.status) == model::StatusGroup::Active;
        let days = i64::from(day_number(self.today) - day_number(task.schedule.due()?));
        (active && days > 0).then_some(days)
    }

    // ---- What is on screen ----

    /// The plan as it is stored.
    pub fn scene(&self) -> Rc<Scene> {
        self.scene
            .borrow_mut()
            .get_or_insert_with(|| {
                Rc::new(layout(&self.rows, self.scale, self.view(), &self.metrics, None))
            })
            .clone()
    }

    /// The plan with the change that is being made.
    pub fn live(&self) -> Rc<Scene> {
        let Some(preview) = self.preview() else { return self.scene() };
        self.live
            .borrow_mut()
            .get_or_insert_with(|| {
                let (rows, view) = (&self.rows, self.view());
                Rc::new(layout(rows, self.scale, view, &self.metrics, Some(preview)))
            })
            .clone()
    }

    pub fn preview(&self) -> Option<&Preview> {
        self.interaction.preview().or(self.held.as_ref())
    }

    /// What a change does, in lines to show beside it.
    pub fn explained(&self, preview: &Preview) -> Vec<String> {
        let mut lines = timeline::tooltip(&self.plan, preview, self.today);
        lines.extend(timeline::hidden_text(preview, &self.rows));
        lines
    }

    pub fn held(&self) -> Option<&Preview> {
        self.held.as_ref()
    }

    pub fn hold(&mut self, preview: Option<Preview>) {
        self.held = preview;
        self.live.take();
    }

    /// Sizes, dates, rows or the scroll position changed.
    fn forget(&mut self) {
        self.scene.take();
        self.live.take();
        self.header.take();
    }

    // ---- The pointer ----

    /// Dragging one of the `selected` tasks moves all of them.
    pub fn handle(&mut self, input: Input, selected: &HashSet<TaskId>) -> Reaction {
        let scene = self.live();
        let stage = Stage {
            plan: &self.plan,
            rows: &self.rows,
            scale: self.scale,
            view: self.view(),
            metrics: &self.metrics,
            scene: &scene,
            selected,
        };
        let reaction = self.interaction.handle(&stage, input);
        if reaction.redraw || reaction.canceled || reaction.done.is_some() {
            self.live.take();
        }
        reaction
    }

    /// How far a drag near the edge scrolls in this frame.
    pub fn edge_scroll(&self, elapsed: Duration) -> Option<Scroll> {
        let scene = self.live();
        let stage = Stage {
            plan: &self.plan,
            rows: &self.rows,
            scale: self.scale,
            view: self.view(),
            metrics: &self.metrics,
            scene: &scene,
            selected: &HashSet::new(), // No drag begins here.
        };
        self.interaction.scroll(&stage, elapsed)
    }

    /// The visible part of a task's bar, on the canvas.
    pub fn bar_of(&self, task: TaskId) -> Option<Rect> {
        self.visible_bar(|bar| bar.task() == Some(task))
    }

    /// The same for the bar of a row.
    pub fn bar_in(&self, row: usize) -> Option<Rect> {
        self.visible_bar(|bar| bar.row == row)
    }

    fn visible_bar(&self, which: impl Fn(&BarShape) -> bool) -> Option<Rect> {
        let scene = self.live();
        let bar = scene.bars.iter().find(|bar| which(bar))?;
        let (width, _) = self.frame.view();
        let left = bar.rect.x.max(0.0);
        let right = bar.rect.right().min(width);
        let y = bar.rect.y + self.frame.header;
        let visible = right > left && y >= self.frame.header && y < self.frame.height;
        visible.then_some(Rect {
            x: left + self.frame.split,
            y,
            width: right - left,
            height: bar.rect.height,
        })
    }

    /// First and last day of a row, for texts.
    pub fn span_of(&self, row: &Row) -> Option<(Date, Date)> {
        let days = row.span?.days();
        Some((date_of(days.start), date_of(days.end - 1)))
    }
}
