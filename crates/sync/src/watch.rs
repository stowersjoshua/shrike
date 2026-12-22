//! Whether tasks stay where the user put them.
//!
//! When a task moves, Wrike moves the tasks after it, also away from dates that the user gave them
//! in the same action or later. The look right after a move shows most of that. But a read can
//! still show the old state for a while, and Wrike may take its time to move the others. So such a
//! task is watched until a later look shows it in its place. If Wrike moved it, the user's dates
//! are sent again. If somebody else may have done it, the user is asked.

use std::collections::BTreeMap;

use jiff::Timestamp;
use model::{Edit, EditId, Schedule, TaskId};
use serde::{Deserialize, Serialize};
use store::{Intent, IntentState, Slot, Store, View};

use crate::job::Subject;
use crate::marks::Move;
use crate::moves::TOGETHER;
use crate::same::{is_shifted, same_schedule};
use crate::{Engine, Ms, Result, SECOND};

/// A read this long after a move shows all that came of it.
const LATE: Ms = 30 * SECOND;

/// If dates did not stay after they were sent again, Wrike takes its time with this chain. Then
/// it has to be quiet for this long before the next attempt.
const CALM: Ms = 5 * SECOND;

/// A task that an edit can have moved, by Wrike's doing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Watched {
    /// The edit with the dates that count. Missing while the only one still waits.
    edit: Option<EditId>,
    /// The dates before Wrike moved it, and after the last time.
    pub before: Schedule,
    pub after: Schedule,
    /// When the edits arrived that can have moved it. Wrike's time.
    movers: Vec<Timestamp>,
    /// The same for edits that the user made after giving the task its dates. If one of them moves
    /// it, that is what the user wants.
    later_movers: Vec<Timestamp>,
    /// Wrike does not say when it takes in a link. If one can have moved the task, that was at this
    /// time or earlier, and nobody knows if there is no time.
    #[serde(default)]
    linked: Option<Timestamp>,
    #[serde(default)]
    has_timeless: bool,
    /// Somebody else may have changed it between two looks.
    pub is_doubtful: bool,
    /// When the task was last changed, as far as we knew then.
    updated: Option<Timestamp>,
    /// A later edit that is about to change it.
    waiting: Option<EditId>,
    /// The settled edit that had the last word when somebody last looked at that.
    last: Option<EditId>,
}

/// What is to be done about a task that is not where the user put it.
enum Cause {
    Wrike,
    /// It follows a task that the user moved later.
    Follows,
    /// Perhaps somebody changed it.
    Unknown,
    /// Somebody changed it long after everything had come to rest.
    Later,
}

impl Watched {
    fn cause(&self, now: &Schedule, changed: Option<Timestamp>) -> Cause {
        if self.is_doubtful {
            return Cause::Unknown;
        }
        // This was already found to be Wrike's doing, or it is no change that Wrike counts.
        if same_schedule(now, &self.after) || changed.is_some() && changed == self.updated {
            return Cause::Wrike;
        }
        let Some(changed) = changed else { return Cause::Unknown };
        if !is_shifted(&self.after, now) {
            return if self.is_long_after(changed) { Cause::Later } else { Cause::Unknown };
        }
        let is_together =
            |mover: &Timestamp| (changed.as_second() - mover.as_second()).abs() <= TOGETHER;
        // A later time says nothing, because Wrike has only one for all changes of a task.
        if self.movers.iter().any(is_together) {
            Cause::Wrike
        } else if self.later_movers.iter().any(is_together) {
            Cause::Follows
        } else if self.is_long_after(changed) {
            Cause::Later
        } else {
            Cause::Unknown
        }
    }

    /// Whether a change came so late that it has nothing to do with the user's moves.
    fn is_long_after(&self, changed: Timestamp) -> bool {
        if self.has_timeless {
            return false;
        }
        let known = [&self.updated, &self.linked].into_iter().flatten();
        let known = known.chain(&self.movers).chain(&self.later_movers).max();
        known.is_some_and(|last| changed.as_second() - last.as_second() > LATE / SECOND)
    }

    /// The same when a later edit of the user has just arrived that can have moved it as well.
    /// `before` and `updated` are the dates and the time of the last change from before that.
    fn cause_after(
        &self,
        before: &Schedule,
        arrived: Option<Timestamp>,
        changed: Option<Timestamp>,
        updated: Option<Timestamp>,
    ) -> Cause {
        let Some(changed) = changed else { return Cause::Follows };
        let apart = |mover: &Timestamp| (changed.as_second() - mover.as_second()).abs();
        let earlier = self.movers.iter().map(apart).min().filter(|apart| *apart <= TOGETHER);
        // If it is known to have been somewhere else already, more than one edit has moved it.
        let is_alone = same_schedule(&self.after, before);
        let by_later = if is_alone { Cause::Follows } else { Cause::Unknown };
        match (earlier, arrived) {
            (None, _) => by_later,
            // It had moved before the later edit was there.
            (Some(_), Some(arrived)) if changed.as_second() < arrived.as_second() => Cause::Wrike,
            // An edit from before moved it, only later than we looked.
            (Some(earlier), Some(arrived)) if earlier < apart(&arrived) => Cause::Wrike,
            (Some(_), Some(_)) => by_later,
            (Some(_), None) if updated == Some(changed) => Cause::Wrike,
            // Wrike does not say when it takes in a link.
            (Some(_), None) => Cause::Unknown,
        }
    }
}

impl Engine {
    /// Starts to watch a task, or goes on with it. `after` are its dates right after an edit that
    /// can have moved it. `arrived` is when that was. `is_ours` tells whether Wrike has moved the
    /// task because of that edit, if it is somewhere else now.
    pub(crate) fn watch(
        &mut self,
        view: &View<'_>,
        note: &Move,
        arrived: Option<Timestamp>,
        is_ours: bool,
        (task, before, after): (TaskId, Schedule, Schedule),
    ) -> Result<()> {
        let known = self.push.notes.watched.remove(&task);
        let own = view.own_dates(task, note.by)?;
        let mut is_later = false;
        let mut watched = match known {
            Some(mut known) => {
                let is_newer =
                    known.edit.is_some_and(|edit| own.iter().all(|(own, _)| *own != edit));
                is_later = is_newer && known.waiting.is_none();
                let updated = note.updated.get(&task).copied();
                if is_newer
                    && is_ours
                    && !same_schedule(&before, &after)
                    && self.is_in_place(view, known.edit, &before)?
                {
                    match known.cause_after(&before, arrived, view.changed_at(task)?, updated) {
                        Cause::Follows if known.waiting.is_none() => return Ok(()),
                        // Only the edit that waits can still count. If the user takes it back, the
                        // task stays where it went with the other one.
                        Cause::Follows => known.edit = None,
                        Cause::Unknown | Cause::Later => known.is_doubtful |= is_later,
                        Cause::Wrike => {}
                    }
                }
                // Something else changed it before that. Perhaps Wrike did, but later than we
                // looked.
                known.is_doubtful |= !same_schedule(&known.after, &before)
                    && !matches!(known.cause(&before, updated), Cause::Wrike);
                known
            }
            None => {
                let mut there = None;
                for (edit, _) in own {
                    if self.is_in_place(view, Some(edit), &before)? {
                        there = Some(edit);
                    }
                }
                let waiting = view.waiting_dates(task, there)?;
                if there.is_none() && waiting.is_none() {
                    return Ok(());
                }
                Watched {
                    edit: there,
                    before,
                    after,
                    movers: Vec::new(),
                    later_movers: Vec::new(),
                    linked: None,
                    has_timeless: false,
                    is_doubtful: false,
                    updated: None,
                    waiting,
                    last: view.last_dates(task)?,
                }
            }
        };
        watched.after = after;
        watched.is_doubtful |= !is_ours;
        if arrived.is_none() {
            let at = self.push.wrike_time(self.wall);
            watched.linked = at.max(watched.linked);
            watched.has_timeless |= at.is_none();
        }
        if is_later { &mut watched.later_movers } else { &mut watched.movers }.extend(arrived);
        watched.updated = view.changed_at(task)?;
        self.push.notes.watched.insert(task, watched);
        self.push.watch_until.insert(task, self.now + LATE);
        Ok(())
    }

    /// Whether these are the dates that an edit gave a task, or what Wrike made of them.
    pub(crate) fn is_in_place(
        &self,
        view: &View<'_>,
        edit: Option<EditId>,
        now: &Schedule,
    ) -> Result<bool> {
        let Some(edit) = edit else { return Ok(false) };
        let Edit::SetSchedule(_, wanted) = view.intent(edit)?.edit else {
            return Ok(false);
        };
        let given = self.push.notes.given.get(&edit).unwrap_or(&wanted);
        Ok(same_schedule(now, &wanted) || same_schedule(now, given))
    }

    /// Wrike has an edit. If it gave a watched task new dates, those count now. This has to be
    /// stored together with the edit, or else the old dates would be sent again after a crash.
    /// `arrived` is when Wrike got them, if it told.
    pub(crate) fn has_dates(
        &mut self,
        view: &View<'_>,
        intent: &Intent,
        arrived: Option<Timestamp>,
    ) -> Result<()> {
        let Edit::SetSchedule(task, wanted) = intent.edit else { return Ok(()) };
        if !self.push.notes.watched.contains_key(&task) {
            return Ok(());
        }
        let Some(now) = view.server_task(task)?.map(|task| task.schedule) else { return Ok(()) };
        // If the answer was slow, a list can already have shown what happened to the task since.
        let is_there = self.is_in_place(view, Some(intent.id), &now)?;
        let given = self.push.notes.given.get(&intent.id).copied().unwrap_or(wanted);
        let there = if is_there { now } else { given };
        if let Some(watched) = self.push.notes.watched.get_mut(&task) {
            watched.edit = Some(intent.id);
            (watched.before, watched.after) = (there, there);
            watched.is_doubtful = false;
            watched.updated = if is_there { view.changed_at(task)? } else { arrived };
            watched.last = view.last_dates(task)?;
            // Another move can have left just before, and Wrike may still be about to follow it.
            self.push.watch_until.insert(task, self.now + LATE);
        }
        Ok(())
    }

    /// Whether a watched task rests, so that it is time to look where it is.
    fn rests(&self, task: TaskId, watched: &Watched) -> bool {
        let mut open = self.push.notes.moves.iter().flat_map(|note| &note.before);
        watched.waiting.is_none() && !open.any(|(moved, _)| *moved == task)
    }

    /// When the next watched task has to be looked at.
    pub(crate) fn next_look(&self) -> Option<Ms> {
        let resting = self.push.notes.watched.iter().filter(|(task, own)| self.rests(**task, own));
        let until = resting.filter_map(|(task, _)| self.push.watch_until.get(task)).copied();
        until
            .chain(self.push.calm_at)
            .chain(self.push.slow_at)
            .filter(|until| *until > self.now)
            .min()
    }

    /// Looks where the watched tasks are, and puts those back that Wrike has moved. Not while an
    /// edit is on its way that can move one once more, and not while a later edit is about to
    /// change it.
    pub(crate) fn check_watched(&mut self, store: &mut Store) -> Result<()> {
        let view = store.view();
        let (mut again, mut ask) = (Vec::new(), Vec::new());
        let mut kept = BTreeMap::new();
        for (task, mut watched) in std::mem::take(&mut self.push.notes.watched) {
            if let Some(waiting) = view.waiting_dates(task, watched.edit)? {
                watched.waiting = Some(waiting);
            } else {
                // If the one that waited was taken back, the dates from before it count again.
                let waited = watched.waiting.take();
                // There can be others that never waited, because Wrike had their dates already.
                let last = view.last_dates(task)?.filter(|last| Some(*last) > watched.last);
                let changed = last.or(waited).map(|id| view.intent(id)).transpose()?;
                // The user has decided to keep what Wrike has.
                if changed.is_some_and(|edit| {
                    edit.slot == Slot::Schedule && edit.state == IntentState::Discarded
                }) {
                    continue;
                }
                if last.is_some() {
                    (watched.edit, watched.last) = (last, last);
                }
            }
            let until = *self.push.watch_until.entry(task).or_insert(self.now + LATE);
            if !self.rests(task, &watched) {
                kept.insert(task, watched);
                continue;
            }
            let here = view.server_task(task)?.map(|task| task.schedule);
            let (Some(edit), Some(now)) = (watched.edit, here) else { continue };
            if !self.is_in_place(&view, Some(edit), &now)? {
                match watched.cause(&now, view.changed_at(task)?) {
                    Cause::Wrike => again.push((task, edit)),
                    Cause::Unknown => ask.push(edit),
                    Cause::Follows | Cause::Later => continue,
                }
                kept.insert(task, watched);
                continue;
            }
            let subject = Subject::Task(task);
            if self.push.look(subject, until).is_some() {
                continue;
            }
            if self.now >= until && self.is_readable(&view, task)? {
                self.push.need(subject, until);
            }
            kept.insert(task, watched);
        }
        self.push.watch_until.retain(|task, _| kept.contains_key(task));
        self.push.sent_again.retain(|task, _| kept.contains_key(task));
        self.push.notes.watched = kept;
        let again = self.due_again(&view, &again)?;
        if again.is_empty() && ask.is_empty() {
            return Ok(());
        }
        let wall = self.wall;
        self.write(store, |_, tx| {
            tx.move_again(&again, wall)?;
            tx.ask_again(&ask, wall)
        })?;
        self.notice_edits(store)
    }

    /// Which dates to send again now. Wrike moves whatever is after a task along with it, so only
    /// the first tasks are sent, and the others are looked at again afterward.
    fn due_again(&mut self, view: &View<'_>, moved: &[(TaskId, EditId)]) -> Result<Vec<EditId>> {
        self.push.calm_at = None;
        let tasks: Vec<TaskId> = moved.iter().map(|(task, _)| *task).collect();
        let first = self.push.chains.first_of(view, &tasks)?;
        let calm = self.push.moved_at + CALM;
        let mut due = Vec::new();
        for (task, edit) in moved.iter().filter(|(task, _)| first.contains(task)) {
            let count = self.push.sent_again.entry(*task).or_default();
            if *count > 0 && self.now < calm {
                self.push.calm_at = Some(calm);
                continue;
            }
            *count += 1;
            due.push(*edit);
        }
        Ok(due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_edits_that_can_have_moved_a_task_are_told_apart() {
        let at = |second: i64| Timestamp::from_second(1_000 + second).unwrap();
        let watched = |movers: Vec<Timestamp>| Watched {
            edit: Some(EditId(1)),
            before: Schedule::UNSCHEDULED,
            after: Schedule::UNSCHEDULED,
            movers,
            later_movers: Vec::new(),
            linked: None,
            has_timeless: false,
            is_doubtful: false,
            updated: None,
            waiting: None,
            last: None,
        };
        let cause = |movers: Vec<Timestamp>, arrived: i64, changed: i64| {
            let before = Schedule::UNSCHEDULED;
            watched(movers).cause_after(&before, Some(at(arrived)), Some(at(changed)), None)
        };
        assert!(
            matches!(cause(vec![at(0)], 2, 1), Cause::Wrike),
            "before the later edit was there"
        );
        assert!(matches!(cause(vec![at(0)], 2, 2), Cause::Follows), "with the later edit");
        assert!(matches!(cause(vec![], 2, 1), Cause::Follows), "nothing else can have done it");
        let elsewhere = Schedule::Milestone { due: jiff::civil::date(2026, 3, 2).at(17, 0, 0, 0) };
        let now = Some(at(2));
        let cause = watched(vec![at(2)]).cause_after(&elsewhere, now, now, None);
        assert!(matches!(cause, Cause::Unknown), "an earlier edit has moved it as well");
    }
}
