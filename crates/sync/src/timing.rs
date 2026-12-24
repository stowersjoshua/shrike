//! What is done from time to time, and how often.

use store::Store;

use crate::job::What;
use crate::{Activity, Engine, HOUR, MINUTE, Ms, Result, SECOND};

/// After this time an action can no longer be undone.
pub const HISTORY: jiff::SignedDuration = jiff::SignedDuration::from_hours(30 * 24);

impl Engine {
    /// The time between two checks.
    pub(crate) fn interval(&self, what: What) -> Ms {
        let is_active = self.activity == Activity::Active;
        let base = match (is_active, self.scope.is_some() || self.task.is_some()) {
            (true, true) => 15 * SECOND,
            (true, false) => MINUTE,
            (false, _) => 5 * MINUTE,
        };
        let open = if is_active { 1 } else { 10 };
        match what {
            What::Changes => base,
            What::Bin | What::RecentComments => 2 * base,
            What::Folders => 4 * base,
            What::AllFolders => 30 * MINUTE,
            What::LastWeek => HOUR,
            What::Reference => 6 * HOUR,
            What::Tidy => 24 * HOUR,
            What::OpenComments => 20 * SECOND * open,
            What::OpenTask | What::OpenLinks | What::OpenFiles | What::OpenApprovals => {
                2 * MINUTE * open
            }
        }
    }

    /// Whether it is time for something. If not, asks to be called when it is.
    pub(crate) fn is_due(&mut self, what: What) -> bool {
        let Some(done) = self.done.get(&what).copied() else { return true };
        let wish = self.marks.wishes.iter().find(|(wished, _)| *wished == what);
        let at = done + wish.map_or(Ms::MAX, |(_, wait)| *wait).min(self.interval(what));
        self.wake_at(at);
        at <= self.now
    }

    pub(crate) fn finish(&mut self, what: What) {
        self.done.insert(what, self.now);
        self.note_time(what);
    }

    /// Notes for the next start that something was done.
    pub(crate) fn note_time(&mut self, what: What) {
        if matches!(what, What::AllFolders | What::LastWeek | What::Reference | What::Tidy) {
            let wall = self.wall;
            self.marks.set_time(what, wall);
        }
    }

    /// A list was read to its end. `began` is when its first request left.
    pub(crate) fn finish_round(&mut self, what: What, began: Ms) {
        self.finish(what);
        self.rounds.insert(what, began);
        // What was wished for later can be missing in the answers.
        // The others are settled, also if they were in more of a hurry.
        self.wished_at.retain(|(wished, _), at| *wished != what || *at >= began);
        self.marks.wishes.retain(|(wished, _)| *wished != what);
        let open = self.wished_at.keys().filter(|(wished, _)| *wished == what);
        self.marks.wishes.extend(open.min());
    }

    /// Makes things due now.
    pub(crate) fn forget_done(&mut self, what: &[What]) {
        self.done.retain(|known, _| !what.contains(known));
    }

    /// Makes something due, but not before it was finished for this long.
    pub(crate) fn hurry(&mut self, what: What, not_within: Ms) {
        self.wished_at.insert((what, not_within), self.now);
        let wishes = &mut self.marks.wishes;
        match wishes.iter_mut().find(|(wished, _)| *wished == what) {
            Some((_, wait)) => *wait = not_within.min(*wait),
            None => wishes.push((what, not_within)),
        }
    }

    /// Makes something due, unless it was done very recently.
    fn hurry_if_old(&mut self, what: What, not_within: Ms) {
        if self.done.get(&what).is_some_and(|done| self.now - done >= not_within) {
            self.done.remove(&what);
        }
    }

    pub(crate) fn check_everything(&mut self) {
        self.network.retry_at = self.now;
        for setback in self.troubles.values_mut().chain(self.reads.bad.values_mut()) {
            setback.not_before = self.now;
        }
        self.forget_done(&[
            What::Changes,
            What::Bin,
            What::Folders,
            What::RecentComments,
            What::OpenTask,
            What::OpenLinks,
            What::OpenComments,
            What::OpenFiles,
            What::OpenApprovals,
        ]);
        // These take many requests, and the user may press the key several times.
        for what in [What::AllFolders, What::LastWeek] {
            self.hurry_if_old(what, 30 * SECOND);
        }
        self.hurry_if_old(What::Reference, 10 * MINUTE);
        self.hurry_scans(30 * SECOND);
    }

    /// Forgets old history once a day.
    pub(crate) fn tidy(&mut self, store: &mut Store) -> Result<()> {
        if !self.marks.first.done || !self.is_due(What::Tidy) {
            return Ok(());
        }
        self.finish(What::Tidy);
        if let Ok(before) = self.wall.checked_sub(HISTORY) {
            self.write(store, |engine, tx| {
                tx.prune_history(before)?;
                // A task in the recycle bin can outlast the edits that its dates are compared with.
                let (view, watched) = (tx.view()?, &mut engine.push.notes.watched);
                watched.retain(|_, watched| watched.edits().all(|edit| view.intent(edit).is_ok()));
                Ok(())
            })?;
        }
        store.maintain()
    }
}
