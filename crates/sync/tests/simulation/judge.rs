//! What must be true in the end.

use std::collections::{BTreeMap, BTreeSet};

use api::Id;
use jiff::{SignedDuration, Timestamp};
use model::Edit;
use sim::{Entity, What};
use store::IntentState;

use crate::scenario::Scenario;

impl Scenario {
    pub fn check(&mut self) {
        self.run.check();
        self.run.check_budget();
        self.check_created();
        self.check_confirmed();
        self.check_overwritten();
        self.check_folders();
    }

    /// By then the actions of the user can no longer be undone, and what belongs to them goes.
    pub fn check_a_month_later(&mut self) {
        let edits = self.run.edits();
        // The clock of the computer can have been more than a day ahead when they were made.
        self.come_back_after(33);
        let is_kept = |scenario: &Self| {
            let view = scenario.run.view();
            edits.iter().all(|edit| view.intent(edit.id).is_ok())
        };
        // What was undone goes a day after its undo. If the user undid everything, no edit can be
        // gone yet. The newest edit goes on the second day, because its undo made none.
        if is_kept(self) && edits.iter().all(|edit| edit.state == IntentState::Canceled) {
            self.come_back_after(1);
        }
        assert!(!is_kept(self), "all of {} edits are still there", edits.len());
    }

    /// Starts the application again after so many days, and lets it run for two hours.
    fn come_back_after(&mut self, days: i64) {
        let later = self.run.sim.now().checked_add(SignedDuration::from_hours(days * 24)).unwrap();
        self.run.sim.advance_to(later);
        self.run.crash();
        self.run.pass(2 * 3600);
        self.run.check();
    }

    /// Whether the user saw a title before typing another one, perhaps with some in between.
    fn had_seen(&self, typed: &str, title: &str) -> bool {
        // Wrike has no commas in the names of folders, but the user may still see the own one.
        let is_same = |seen: &str| seen.replace(',', " ") == title.replace(',', " ");
        let mut at = typed;
        while !self.typed.insisted.contains(at) {
            match self.typed.titles.get(at) {
                Some(seen) if is_same(seen) => return true,
                Some(seen) => at = seen,
                // Not a title of the user, or one that was undone.
                None => return at == typed,
            }
        }
        true
    }

    /// Nothing that the user made ever exists twice, and nothing that counts as sent is missing.
    pub fn check_created(&self) {
        let mut created: BTreeMap<String, BTreeSet<&Id>> = BTreeMap::new();
        for effect in self.run.sim.log().effects() {
            if effect.what == What::Erased && effect.entity == Entity::Task {
                // No trace of it is left. If the answer to its create was lost as well, nobody can
                // tell that it ever arrived, and the user's task has to be made again. A task in
                // the recycle bin still counts, because it can be found there.
                created.values_mut().for_each(|copies| _ = copies.remove(&effect.id));
            }
            if effect.what != What::Created || !effect.by_client {
                continue;
            }
            let field = match effect.entity {
                Entity::Task | Entity::Folder => "title",
                Entity::Comment => "text",
                Entity::Attachment => "name",
                Entity::Dependency | Entity::Timelog => continue,
            };
            let value = effect.changes.iter().find(|change| change.field == field);
            let text = value.unwrap().to.as_str().unwrap().to_owned();
            let allowed = 1 + usize::from(self.typed.repeated.contains(&text));
            let copies = created.entry(text.clone()).or_default();
            copies.insert(&effect.id);
            assert!(copies.len() <= allowed, "{text:?} exists {} times", copies.len());
        }
        for intent in self.run.edits() {
            let text = match &intent.edit {
                Edit::AddComment { markup, .. } => markup.clone(),
                Edit::CreateTask(new) => new.title.clone(),
                _ => continue,
            };
            if intent.state == IntentState::Acknowledged {
                let is_there = created.contains_key(&text) || text.starts_with("New ");
                assert!(is_there || is_title(&text), "{text:?} was never created");
            }
        }
    }

    /// What counts as sent has arrived.
    fn check_confirmed(&self) {
        let view = self.run.view();
        for intent in self.run.edits() {
            let (IntentState::Acknowledged, Edit::SetTitle(task, title)) =
                (intent.state, &intent.edit)
            else {
                continue;
            };
            let id = view.remote_id(store::Entity::Task(*task)).unwrap().unwrap();
            let log = self.run.sim.log();
            let values = log.values(&id, "title");
            let arrived = values.iter().any(|value| value.as_str() == Some(title));
            assert!(arrived || !is_title(title), "{title:?} did not arrive");
        }
    }

    /// A title that the user never saw is not replaced without asking.
    fn check_overwritten(&self) {
        let mut set_at: BTreeMap<(&Id, &str), Timestamp> = BTreeMap::new();
        for effect in self.run.sim.log().effects() {
            for change in effect.changes.iter().filter(|change| change.field == "title") {
                let Some(to) = change.to.as_str() else { continue };
                set_at.insert((&effect.id, to), effect.at);
                if !effect.by_client || effect.what != What::Changed {
                    continue;
                }
                let from = change.from.as_str().unwrap_or_default();
                let known = self.had_seen(to, from) || self.typed.titles.contains_key(from);
                // Between the last look and the write there is always a short time.
                let age = set_at
                    .get(&(&effect.id, from))
                    .map(|at| effect.at.as_second() - at.as_second());
                assert!(
                    known || age.is_some_and(|seconds| seconds < 100),
                    "{from:?} was replaced by {to:?} without asking"
                );
            }
        }
    }
}

/// Only titles that the user typed in this test are unique.
fn is_title(text: &str) -> bool {
    text.starts_with("User's note")
}
