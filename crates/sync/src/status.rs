//! What the user is told about the state of things, and what changed for the views.

use model::{SyncPhase, SyncStatus};
use store::ChangeSet;

use crate::Engine;
use crate::job::{Item, Job};

impl Engine {
    pub(crate) fn current_status(&self) -> SyncStatus {
        let failing = [Job::Changes, Job::First, Job::Reference(Item::Account)]
            .into_iter()
            .filter_map(|job| self.troubles.get(&job))
            .find(|trouble| trouble.count >= 3);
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
