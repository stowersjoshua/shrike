//! Scrolling through the weeks, and going to a month, a week or a day.

use adw::prelude::*;
use gtk::subclass::prelude::*;

use crate::canvas::{Canvas, Mode};
use crate::layout::{Day, WEEKS, Week, column_of, first_day, week_of};

/// Rows of a month: enough for any month, whatever weekday it begins on.
const ROWS: f64 = 6.0;

impl Canvas {
    pub fn resized(&self) {
        self.check_font();
        let imp = self.imp();
        let height = f64::from(self.height());
        let row = match imp.mode.get() {
            Mode::Month => (height / ROWS).max(self.metrics().min_row()),
            Mode::Week => height.max(self.metrics().min_row()),
        };
        imp.row.set(row);
        // The width decides where text is cut off.
        imp.weeks.borrow_mut().clear();
        if imp.wants_today.get() {
            imp.top.set(self.top_for(self.plan().today));
        }
        self.configure();
        imp.on_scroll.emit(&());
    }

    pub fn configure(&self) {
        let imp = self.imp();
        let (row, height) = (imp.row.get(), f64::from(self.height()));
        if row <= 0.0 {
            return;
        }
        let total = f64::from(WEEKS) * row;
        imp.top.set(imp.top.get().clamp(0.0, (total - height).max(0.0) / row));
        let value = imp.top.get() * row;
        imp.quietly(|adjustment| {
            adjustment.configure(value, 0.0, total, row, height, height);
        });
    }

    pub fn scrolled(&self, value: f64) {
        let imp = self.imp();
        if imp.row.get() <= 0.0 {
            return;
        }
        imp.top.set(value / imp.row.get());
        imp.wants_today.set(false);
        imp.hover.set(None);
        self.queue_draw();
        imp.on_scroll.emit(&());
        self.follow_pointer();
    }

    /// Goes to a week, which will be at the top.
    pub fn scroll_to(&self, top: f64, animate: bool) {
        let imp = self.imp();
        imp.wants_today.set(false);
        if let Some(running) = imp.animation.take() {
            running.pause();
        }
        let adjustment = self.vadjustment();
        let row = imp.row.get();
        let (Some(adjustment), true) = (adjustment, row > 0.0) else {
            imp.top.set(top);
            return;
        };
        let far = (top - imp.top.get()).abs() > 12.0;
        if !animate || far {
            adjustment.set_value(top * row);
            return;
        }
        let target = adw::PropertyAnimationTarget::new(&adjustment, "value");
        let animation = adw::TimedAnimation::new(self, adjustment.value(), top * row, 200, target);
        imp.animation.replace(Some(animation.clone()));
        animation.play();
    }

    pub fn top(&self) -> f64 {
        self.imp().top.get()
    }

    /// How many weeks are visible.
    fn visible(&self) -> f64 {
        f64::from(self.height()) / self.imp().row.get().max(1.0)
    }

    /// The first week of the month that contains `day`, or one that has the day in view if the
    /// window is too low for the whole month.
    fn top_for(&self, day: Day) -> f64 {
        let week = week_of(day);
        if self.imp().mode.get() == Mode::Week {
            return week.into();
        }
        let days = self.plan().days;
        let first = week_of(days.number(days.date(day).first_of_month()));
        let lowest = week + 1 - (self.visible().floor() as Week).max(1);
        first.max(lowest).into()
    }

    /// Shows the month or week around a day and moves the cursor there.
    pub fn go_to(&self, day: Day) {
        let imp = self.imp();
        imp.day.set(day);
        imp.on_more.set(false);
        imp.range.set(None);
        self.scroll_to(self.top_for(day), true);
        if imp.row.get() <= 0.0 {
            // Not laid out yet, so the first week to show is not known either.
            imp.wants_today.set(day == self.plan().today);
        }
        self.queue_draw();
    }

    /// Scrolls only if the week is not completely in view.
    pub fn reveal(&self, day: Day) {
        let (week, top, visible) = (f64::from(week_of(day)), self.top(), self.visible());
        if week < top {
            self.scroll_to(week, false);
        } else if week + 1.0 > top + visible {
            self.scroll_to((week + 1.0 - visible).min(week), false);
        }
    }

    /// A day of the month, or of the week, that the title names.
    pub fn title_day(&self) -> Day {
        let (top, visible) = (self.top(), self.visible());
        match self.mode() {
            Mode::Week => first_day((top + 0.5).floor() as Week),
            Mode::Month if visible < 2.0 => first_day((top + 0.5).floor() as Week) + 6,
            Mode::Month => first_day((top + (visible / 2.0).min(2.0)).floor() as Week) + 3,
        }
    }

    /// The next or previous month or week.
    pub fn turn(&self, by: i32) {
        let days = self.plan().days;
        match self.mode() {
            Mode::Week => {
                let day = first_day(week_of(self.title_day()) + by);
                self.go_to(day + column_of(self.imp().day.get()) as Day);
            }
            Mode::Month => {
                let first = days.date(self.title_day()).first_of_month();
                let first = first.saturating_add(jiff::Span::new().months(by));
                let day = days.date(self.imp().day.get()).day();
                let last = first.last_of_month().day();
                let day = first.with().day(day.min(last)).build().unwrap_or(first);
                self.go_to(days.number(day));
                // The whole month, even if that hides the cursor in a low window.
                self.scroll_to(week_of(days.number(first)).into(), true);
            }
        }
    }

    pub fn mode(&self) -> Mode {
        self.imp().mode.get()
    }

    pub fn set_mode(&self, mode: Mode) {
        let imp = self.imp();
        if imp.mode.get() == mode {
            return;
        }
        // The same days stay in view: the cursor, or else today, or else what the title says.
        let visible = self.grid().weeks();
        let seen = |day: &Day| visible.contains(&week_of(*day));
        let around = [imp.day.get(), self.plan().today].into_iter().find(seen);
        let around = around.unwrap_or_else(|| self.title_day());
        imp.mode.set(mode);
        imp.metrics.set(None);
        if imp.row.get() > 0.0 {
            self.resized();
            self.scroll_to(self.top_for(around), false);
        }
        self.queue_draw();
    }
}
