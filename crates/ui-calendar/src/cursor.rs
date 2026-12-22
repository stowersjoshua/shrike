//! Moving through days and tasks with the arrow keys. No GTK.

use crate::layout::{Day, WEEKS, Week, WeekLayout, column_of, week_of};

/// What the cursor is on, within its day.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// The day itself.
    Day,
    /// A bar, by the position of its span.
    Span(usize),
    /// The number of hidden tasks.
    More,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub day: Day,
    pub on: On,
}

/// From top to bottom, below the day itself.
fn stops(layout: &WeekLayout, day: Day) -> Vec<(usize, On)> {
    let column = column_of(day);
    let bars = layout.on(column).map(|s| (s.lane, On::Span(s.span)));
    let more = (layout.more[column] > 0).then_some((layout.more_lane, On::More));
    bars.chain(more).collect()
}

fn inside(day: Day) -> Day {
    day.clamp(0, WEEKS * 7 - 1)
}

impl Cursor {
    /// Goes to another day. A task that is there as well stays under the cursor, otherwise the
    /// one at the nearest height is next.
    pub fn days(self, by: i32, layout: impl Fn(Week) -> WeekLayout) -> Self {
        let day = inside(self.day.saturating_add(by));
        let there = stops(&layout(week_of(day)), day);
        let here = stops(&layout(week_of(self.day)), self.day);
        let lane = here.iter().find(|(_, on)| *on == self.on).map(|(lane, _)| *lane);
        let on = if there.iter().any(|(_, on)| *on == self.on) {
            self.on
        } else {
            lane.and_then(|lane| there.iter().min_by_key(|(l, _)| l.abs_diff(lane)))
                .map_or(On::Day, |(_, on)| *on)
        };
        Self { day, on }
    }

    /// Goes to the next thing below on the same day, then to the same day a week later.
    pub fn down(self, layout: impl Fn(Week) -> WeekLayout) -> Self {
        let stops = stops(&layout(week_of(self.day)), self.day);
        let at = stops.iter().position(|(_, on)| *on == self.on).map_or(0, |at| at + 1);
        match stops.get(at) {
            Some((_, on)) => Self { on: *on, ..self },
            None if self.day + 7 >= WEEKS * 7 => self,
            None => Self { day: self.day + 7, on: On::Day },
        }
    }

    /// The way back of [`down`](Self::down).
    pub fn up(self, layout: impl Fn(Week) -> WeekLayout) -> Self {
        let here = stops(&layout(week_of(self.day)), self.day);
        match here.iter().position(|(_, on)| *on == self.on) {
            Some(0) => Self { on: On::Day, ..self },
            Some(at) => Self { on: here[at - 1].1, ..self },
            None if self.day < 7 => self,
            None => {
                let day = self.day - 7;
                let above = stops(&layout(week_of(day)), day);
                Self { day, on: above.last().map_or(On::Day, |(_, on)| *on) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use model::TaskId;

    use super::*;
    use crate::layout::{Lanes, Span};

    fn layout(week: Week) -> WeekLayout {
        // Two bars on Monday to Wednesday, three more on Tuesday, one in the next week.
        let spans = [(1, 3), (1, 2), (2, 2), (2, 2), (2, 2), (9, 9)].into_iter().zip(1..);
        let spans: Vec<_> = spans
            .map(|((first, last), id)| Span { task: TaskId(id), first, last, is_summary: false })
            .collect();
        WeekLayout::fit(Lanes::new(&spans).week(week), 3)
    }

    fn at(day: Day, on: On) -> Cursor {
        Cursor { day, on }
    }

    #[test]
    fn down_visits_everything_on_a_day_and_up_goes_back() {
        let mut path = vec![at(2, On::Day)];
        for _ in 0..5 {
            path.push(path[path.len() - 1].down(layout));
        }
        let on: Vec<_> = path.iter().map(|c| (c.day, c.on)).collect();
        let tuesday = [On::Day, On::Span(0), On::Span(1), On::More].map(|on| (2, on));
        assert_eq!(on[..4], tuesday);
        assert_eq!(on[4..], [(9, On::Day), (9, On::Span(5))]);
        for pair in path.windows(2) {
            assert_eq!(pair[1].up(layout), pair[0]);
        }
    }

    #[test]
    fn sideways_stays_on_the_task_and_then_at_its_height() {
        let first = at(1, On::Span(1));
        assert_eq!(first.days(1, layout), at(2, On::Span(1)));
        assert_eq!(first.days(2, layout), at(3, On::Span(0)));
        assert_eq!(first.days(3, layout), at(4, On::Day));
        assert_eq!(at(0, On::Day).days(-1, layout), at(0, On::Day));
        assert_eq!(at(0, On::Day).up(layout), at(0, On::Day));
    }
}
