//! What the user is told about the state of things, and what changed for the views.

use api::Id;
use model::{SyncPhase, SyncStatus};
use store::{ChangeSet, Store, View};

use crate::job::{Job, What};
use crate::{Engine, Result};

impl Engine {
    pub(crate) fn current_status(&self) -> SyncStatus {
        let failing = self
            .troubles
            .iter()
            .filter(|(job, trouble)| trouble.count >= 3 && self.is_needed(job))
            .map(|(_, trouble)| trouble)
            .next();
        let phase = if self.signed_out {
            SyncPhase::NeedsSignIn
        } else if self.network.offline {
            SyncPhase::Offline
        } else if self.budget.is_paused() {
            SyncPhase::Throttled
        } else if let Some(trouble) = failing {
            let reason = trouble.message.as_deref().unwrap_or("the connection was lost");
            SyncPhase::Failed {
                message: format!(
                    "Wrike does not answer as expected ({reason}). Trying again by itself."
                ),
            }
        } else if !self.marks.first.done {
            SyncPhase::Syncing { done: self.marks.first.count, total: None }
        } else {
            SyncPhase::Idle
        };
        let pending = self.push.line.pending();
        SyncStatus { phase, last_success: self.last_success, pending }
    }

    /// Whether what we have goes out of date, or stays incomplete, if this request fails.
    fn is_needed(&self, job: &Job) -> bool {
        match job {
            Job::First | Job::Changes | Job::Bin | Job::Folders | Job::RecentComments => true,
            Job::AllFolders => self.marks.folders.is_none(),
            Job::LastWeek => !self.marks.was_done(What::LastWeek),
            Job::Reference(item) => item.is_essential(),
            Job::Scan(folder) => {
                self.marks.new_folders.contains(folder) || self.marks.taken_back.contains(folder)
            }
            // Not a single one, but all that were tried.
            Job::Tasks(_) => true,
            _ => false,
        }
    }

    /// Works out the time of the last success. It promises:
    ///
    /// Everything that happened in Wrike before this time is here, as far as Wrike reports it:
    /// tasks that were made, changed or deleted, folders, and comments. So whatever turns up
    /// later has happened later, and a deleted task is not shown.
    ///
    /// It is the time at which the oldest of the last complete rounds of these lists began. The
    /// first one also waits for the first load, for the user, the people and the spaces, and for
    /// the comments of the last week. While a space or a folder is loaded that was not here
    /// before, or a doubtful task is read again, it stands still.
    ///
    /// It does not wait for a task that Wrike refuses to show or stumbles over every time. It
    /// says nothing about what Wrike does not report, which the comparison of all ids finds within
    /// an hour or so, nor about descriptions of old tasks and older comments, which can still be
    /// loading. Wrike's lists can lag behind by some seconds, so the next round may still bring a
    /// change from just before this time.
    pub(crate) fn note_success(&mut self, store: &Store) -> Result<()> {
        let is_loaded = self.marks.first.done
            && self.marks.known
            && self.marks.folders.is_some()
            && self.marks.was_done(What::LastWeek);
        if !is_loaded {
            return Ok(());
        }
        let bin = self.marks.recycle_bin.as_ref().map(|_| What::Bin);
        let lists = [What::Changes, What::Folders, What::RecentComments].into_iter().chain(bin);
        let mut began = Vec::new();
        for list in lists {
            let Some(at) = self.rounds.get(&list) else { return Ok(()) };
            began.push(*at);
        }
        let covered = began.into_iter().min();
        if covered > self.succeeded && !self.is_catching_up(&store.view())? {
            self.succeeded = covered;
            self.last_success = covered.map(|at| self.wall_of(at));
        }
        Ok(())
    }

    /// Whether we know of something that is still missing or wrong here.
    fn is_catching_up(&self, view: &View<'_>) -> Result<bool> {
        if !self.marks.new_folders.is_empty() || !self.marks.taken_back.is_empty() {
            return Ok(true);
        }
        let is_open = |id: &Id| !self.reads.gave_up(id, self.now) && !self.reads.is_bad(id);
        Ok(self.marks.probe.iter().any(is_open)
            || view.to_refetch()?.iter().any(|(_, id)| is_open(id)))
    }
}

/// Adds the changes of a later write.
pub(crate) fn merge(all: &mut ChangeSet, new: ChangeSet) {
    all.tasks.generation = all.tasks.generation.max(new.tasks.generation);
    all.tasks.reset |= new.tasks.reset;
    if all.tasks.reset {
        all.tasks.tasks.clear();
    } else {
        all.tasks.tasks.extend(new.tasks.tasks);
        all.tasks.tasks.sort_unstable();
        all.tasks.tasks.dedup();
    }
    all.catalog |= new.catalog;
    all.attention = new.attention.or(all.attention);
    all.pending = new.pending.or(all.pending);
}
