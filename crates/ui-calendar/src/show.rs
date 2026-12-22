//! What is visible of the grid, as a picture and in words.

use gtk::graphene::{Point, Rect as Area};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use ui_kit::describe::Part;
use ui_kit::{Palette, format};

use crate::canvas::Canvas;
use crate::cursor::On;
use crate::drag::Kind;
use crate::draw::{self, Brush, Shape};
use crate::layout::{Hit, Rect, Segment, Week, column_of, first_day, week_of};

impl Canvas {
    pub fn paint(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let Some(context) = self.context() else { return };
        let (plan, grid, palette) = (self.plan(), self.grid(), Palette::current());
        let catalog = context.data.catalog();
        let brush = Brush {
            widget: self.upcast_ref(),
            text: &imp.text,
            palette: &palette,
            catalog: &catalog,
            plan: &plan,
            grid: &grid,
            mode: self.mode(),
        };
        let drag = imp.drag.borrow();
        let drag = drag.as_ref().filter(|drag| drag.is_over);
        if let Some((first, last)) = drag.and_then(|drag| drag.days(&plan)).or(self.range()) {
            brush.tint(snapshot, first, last);
        }
        for week in grid.weeks() {
            let painted = self.week(week);
            let node = painted.node.get_or_init(|| {
                let snapshot = gtk::Snapshot::new();
                brush.week(&snapshot, week, &painted.layout);
                snapshot.to_node()
            });
            if let Some(node) = node {
                snapshot.save();
                // Whole pixels, or text and lines get blurred.
                snapshot.translate(&Point::new(0.0, grid.row_top(week).round() as f32));
                snapshot.append_node(node);
                snapshot.restore();
            }
        }

        let shape = |(week, segment): &(Week, Segment)| Shape {
            rect: grid.bar(*week, segment),
            begins: segment.begins,
            ends: segment.ends,
        };
        if drag.is_none() {
            if let Some(Hit::Bar { span, .. }) = imp.hover.get()
                && let Some(span) = plan.spans.get(span)
            {
                for bar in self.bars(|task| task == span.task) {
                    brush.hover(snapshot, shape(&bar));
                }
            }
            let cursor = self.cursor();
            if self.has_focus() {
                brush.focus(snapshot, cursor.day, cursor.on == On::Day);
                if cursor.on == On::More {
                    let layout = &self.week(week_of(cursor.day)).layout;
                    let rect = grid.more(cursor.day, layout);
                    let rect = Rect { x: rect.x + 4.0, width: rect.width - 6.0, ..rect };
                    brush.ring(snapshot, Shape { rect, begins: true, ends: true }, palette.fg);
                }
            }
        }
        if !context.selection.is_empty() {
            for bar in self.bars(|task| context.selection.contains(task)) {
                brush.ring(snapshot, shape(&bar), palette.fg);
            }
        }
        if let Some(drag) = drag {
            for bar in self.bars(|task| drag.changes.iter().any(|change| change.task == task)) {
                brush.fade(snapshot, shape(&bar));
            }
            for (week, segment, entry) in drag.ghosts(&plan, &grid) {
                brush.ghost(snapshot, &entry, shape(&(week, segment)));
            }
            if let Some(note) = drag.note(&plan) {
                brush.note(snapshot, &note, drag.pointer);
            }
        }
        if let Some((reason, at)) = imp.note.get() {
            brush.note(snapshot, reason, at);
        }
    }

    /// What the grid shows, for test scripts and the text dump.
    pub fn parts(&self) -> Vec<Part> {
        let (plan, grid) = (self.plan(), self.grid());
        let selection = self.context().map(|context| context.selection.clone());
        let work = plan.calendar.days(false);
        let mut parts = Vec::new();
        let clip = Area::new(0.0, 0.0, self.width() as f32, self.height() as f32);
        let mut add = |kind, label: String, state: Vec<String>, rect| {
            // Only what can be seen can be clicked.
            if let Some(bounds) = draw::area(rect).intersection(&clip) {
                parts.push(Part { kind, label, state: state.join(", "), bounds });
            }
        };
        for week in grid.weeks() {
            let painted = self.week(week);
            for day in first_day(week)..first_day(week + 1) {
                let date = plan.days.date(day);
                let mut state = Vec::new();
                if day == plan.today {
                    state.push("today".to_owned());
                }
                if !work.is_working(date) {
                    state.push("day off".to_owned());
                }
                if self.has_focus() && day == self.imp().day.get() {
                    state.push("cursor".to_owned());
                }
                if self.range().is_some_and(|(first, last)| (first..=last).contains(&day)) {
                    state.push("selected".to_owned());
                }
                add("day", date.to_string(), state, grid.day(day));
                let count = painted.layout.more[column_of(day)];
                if count > 0 {
                    let rect = grid.more(day, &painted.layout);
                    add("more", date.to_string(), vec![draw::more_text(count)], rect);
                }
            }
            for segment in &painted.layout.shown {
                let entry = &plan.entries[segment.span];
                let mut state = vec![draw::facts(entry, &plan)];
                if !segment.begins {
                    state.push("goes on".to_owned());
                }
                if selection.as_ref().is_some_and(|s| s.contains(entry.task)) {
                    state.push("selected".to_owned());
                }
                let kind = if entry.schedule.is_milestone() { "milestone" } else { "bar" };
                add(kind, entry.title.clone(), state, grid.bar(week, segment));
            }
        }
        let drag = self.imp().drag.borrow();
        if let Some(drag) = drag.as_ref().filter(|drag| drag.is_over) {
            let state = drag.note(&plan).into_iter().collect();
            let rect = drag.days(&plan).map(|(first, _)| grid.day(first)).unwrap_or_default();
            let what = if drag.kind == Kind::Range { "New task" } else { "Moving" };
            add("drag", what.to_owned(), state, rect);
        }
        if let Some((reason, (x, y))) = self.imp().note.get() {
            let rect = Rect { x, y, width: 1.0, height: 1.0 };
            add("note", reason.to_owned(), Vec::new(), rect);
        }
        parts
    }

    /// Says where the keyboard is now.
    pub fn say_cursor(&self) {
        let (plan, cursor) = (self.plan(), self.cursor());
        let date = format::long_date(plan.days.date(cursor.day));
        let count = plan.on(cursor.day).len();
        let text = match cursor.on {
            On::Span(at) => {
                let entry = &plan.entries[at];
                format!("{}, {}", entry.title, draw::facts(entry, &plan))
            }
            On::More => {
                let more = self.week(week_of(cursor.day)).layout.more[column_of(cursor.day)];
                format!("{more} more on {date}")
            }
            On::Day if count == 0 => format!("{date}, no tasks"),
            On::Day => format!("{date}, {}", format::count(count, "task")),
        };
        ui_kit::announce(self, &text);
    }
}
