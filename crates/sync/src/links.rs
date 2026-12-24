//! Links that come back with a task whose deletion was undone.
//!
//! Wrike cuts the links of a deleted task and does not bring them back with it, so they are made
//! again. Unlike for a link that the user makes, nobody is looking: the link may be there already,
//! the other task may be gone, or somebody has changed the dates, and then Wrike would move a task
//! to make the link fit. So all of that is read first.

use api::wire;
use jiff::SignedDuration;
use jiff::civil::DateTime;
use model::{Edit, LinkKind, Schedule, Task, TaskId, WorkCalendar};
use store::{Comeback, Entity, Intent, Trouble};

use crate::decide::{Judge, LINKED_OTHERWISE, Outcome, UNREADABLE, Verdict, aside};
use crate::job::{Found, Subject};
use crate::moves::can_move_others;
use crate::watch::LATE;
use crate::{Ms, Result};

/// Whether Wrike has to move the second task of a link to make the link fit.
fn moves_successor(
    calendar: &WorkCalendar,
    (first, second): (&Schedule, &Schedule),
    (kind, lag): (LinkKind, i64),
) -> bool {
    let start = |schedule: &Schedule| match *schedule {
        Schedule::Planned { start, .. } => Some(start),
        _ => None,
    };
    let due = |schedule: &Schedule| match *schedule {
        Schedule::Planned { due, .. } | Schedule::Milestone { due } => Some(due),
        Schedule::Backlog { .. } => None,
    };
    let (from, to): (Option<DateTime>, Option<DateTime>) = match kind {
        LinkKind::FinishToStart => (due(first), start(second)),
        LinkKind::StartToStart => (start(first), start(second)),
        LinkKind::FinishToFinish => (due(first), due(second)),
        LinkKind::StartToFinish => (start(first), due(second)),
    };
    // Without these dates, Wrike does not accept the link at all, and says so.
    let (Some(from), Some(to)) = (from, to) else { return false };
    let weekends = matches!(second, Schedule::Planned { work_on_weekends: true, .. });
    // Whoever does the second task can work on days that are off for others, and we do not know that.
    // So what is too early on the calendar never fits, even if there is no working time in between.
    calendar.days(weekends).minutes_between(from, to) < lag || lag >= 0 && to < from
}

/// The one question about a link that comes back. It says all that speaks against making it.
fn question(ends: [&Task; 2], is_doubtful: bool, moves: bool) -> Verdict {
    let [first, second] = ends.map(|task| task.title.as_str());
    let somebody = "it is not certain that nobody else has removed it";
    let would_move = format!("Wrike would move “{second}” to make it fit");
    let why = match (is_doubtful, moves) {
        (true, true) => format!("{somebody}, and {would_move}"),
        (false, true) => would_move,
        _ => somebody.to_owned(),
    };
    let text = format!(
        "The link from “{first}” to “{second}” was not made again with its task: {why}. Try again \
         if you want it back, or discard it."
    );
    let trouble = if moves { Trouble::WouldMove(text) } else { Trouble::Rejected(text) };
    Verdict::Do(Outcome::Aside(trouble))
}

impl Judge<'_> {
    pub(crate) fn returning_link(
        &self,
        intent: &Intent,
        since: Ms,
        is_quick: bool,
    ) -> Result<Verdict> {
        let Edit::AddLink { predecessor, successor, kind, lag } = intent.edit else {
            return Ok(Verdict::Send);
        };
        let ends = [predecessor, successor];
        for task in ends {
            if let Some(verdict) = self.suspect(task, UNREADABLE)? {
                return Ok(verdict);
            }
        }
        // Nobody knows yet where these tasks end up.
        let mut open = self.push.notes.moves.iter().filter(|open| open.by != intent.id);
        if open.any(|open| open.before.iter().any(|(moved, _)| ends.contains(moved))) {
            return Ok(Verdict::Wait);
        }
        let mut away = self.push.line.away();
        if away.any(|edit| can_move_others(&edit.edit) && !edit.comes_back) {
            return Ok(Verdict::Wait);
        }
        // Wrike can take its time to move tasks along. A link has more time than that.
        let rest = self.push.pushed_at.map_or(0, |at| at + LATE);
        if self.now < rest {
            return Ok(Verdict::Later(rest));
        }
        // What was read before the task was back says nothing.
        let since = since.max(self.push.restored_at.unwrap_or(0)).max(rest);
        for task in ends {
            if self.just_read(Subject::Task(task), since).is_none() {
                return Ok(Verdict::Look(Subject::Task(task), since));
            }
        }
        let subject = Subject::LinksOf(predecessor);
        let Some(found) = self.look(subject, since) else {
            return Ok(Verdict::Look(subject, since));
        };
        if is_quick {
            return Ok(Verdict::Unsure);
        }
        let there = (self.view.server_task(predecessor)?, self.view.server_task(successor)?);
        let (Some(first), Some(second)) = there else {
            // A subtask can come back with its parent task. If it does later, or if somebody else
            // brings the task back, the link comes again as well.
            return Ok(match self.push.line.is_restoring() {
                true => Verdict::Wait,
                false => Verdict::Do(Outcome::Drop { is_replaced: false }),
            });
        };
        if let Some(verdict) = self.linked_already(intent, ends, found)? {
            return Ok(verdict);
        }
        let calendar = &self.view.catalog()?.calendar;
        let moves = moves_successor(calendar, (&first.schedule, &second.schedule), (kind, lag));
        let looked = self.push.looks.get(&subject).map_or(self.now, |look| look.at);
        let looked = self.wall - SignedDuration::from_millis(self.now - looked);
        Ok(match self.view.comeback(intent.id, looked)? {
            // It is gone, so somebody else has removed it. What the user changed about it since is
            // not thrown away without a word.
            Comeback::Forget if !self.view.is_changed(intent.id)? => {
                Verdict::Do(Outcome::Drop { is_replaced: true })
            }
            Comeback::Make if !moves => Verdict::Send,
            known => question([&first, &second], known != Comeback::Make, moves),
        })
    }

    /// Whether Wrike has a link between two tasks. Then that one counts, whatever it is like.
    pub(crate) fn linked_already(
        &self,
        intent: &Intent,
        [predecessor, successor]: [TaskId; 2],
        found: &Found,
    ) -> Result<Option<Verdict>> {
        let Found::Links(links) = found else { return Ok(None) };
        let id = |task| self.view.remote_id(Entity::Task(task));
        let (Some(first), Some(second)) = (id(predecessor)?, id(successor)?) else {
            return Ok(None);
        };
        let find = |from: &api::Id, to: &api::Id| {
            links.iter().find(|link: &&wire::Dependency| {
                link.predecessor_id.as_ref() == Some(from) && link.successor_id.as_ref() == Some(to)
            })
        };
        Ok(if let Some(link) = find(&first, &second) {
            Some(Verdict::Do(Outcome::Link(Box::new(link.clone()))))
        } else if find(&second, &first).is_none() {
            None
        } else if self.view.is_changed(intent.id)? {
            Some(aside(LINKED_OTHERWISE))
        } else {
            Some(Verdict::Do(Outcome::Drop { is_replaced: true }))
        })
    }
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    fn days(first: i8, last: i8) -> Schedule {
        Schedule::Planned {
            start: date(2026, 3, first).at(9, 0, 0, 0),
            due: date(2026, 3, last).at(17, 0, 0, 0),
            duration: 960,
            work_on_weekends: false,
        }
    }

    #[test]
    fn a_link_that_fits_moves_nothing() {
        let day = model::MINUTES_PER_DAY;
        let moves = |first, second, kind, lag| {
            moves_successor(&WorkCalendar::default(), (&first, &second), (kind, lag))
        };
        let start = LinkKind::FinishToStart;
        // The sixth is a Friday.
        assert!(!moves(days(5, 6), days(9, 10), start, 0), "right after it");
        assert!(moves(days(5, 6), days(9, 10), start, day), "a day too early");
        assert!(!moves(days(5, 6), days(10, 11), start, day));
        assert!(moves(days(5, 6), days(6, 9), start, 0), "on its last day");
        assert!(!moves(days(5, 6), days(6, 9), start, -day), "that may overlap");
        assert!(!moves(days(5, 6), days(5, 9), LinkKind::StartToStart, 0));
        assert!(moves(days(5, 6), days(4, 9), LinkKind::StartToStart, 0));
        assert!(!moves(days(5, 6), days(3, 6), LinkKind::FinishToFinish, 0));
        assert!(moves(days(5, 6), days(3, 5), LinkKind::FinishToFinish, 0));
        assert!(!moves(days(5, 6), days(3, 5), LinkKind::StartToFinish, 0));
        assert!(moves(days(5, 6), days(3, 4), LinkKind::StartToFinish, day));
        assert!(!moves(days(5, 6), Schedule::UNSCHEDULED, start, 0), "refused anyway");
        // From Saturday to Monday, somebody may work.
        assert!(moves(days(9, 10), days(7, 10), LinkKind::StartToStart, 0));
        assert!(!moves(days(7, 10), days(9, 10), LinkKind::StartToStart, 0));
        assert!(
            !moves(days(9, 10), days(6, 10), LinkKind::StartToStart, -day),
            "it may be earlier"
        );
    }
}
