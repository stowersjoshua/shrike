//! The user deletes linked tasks and brings them back, and everything else goes on meanwhile.

use std::collections::{BTreeMap, BTreeSet};

use api::request::{Item, OtherEnd};
use api::{Id, Request};
use model::{Edit, Link, LinkId, TaskId, UndoToken};
use sim::{Call, Effect, Entity, Entry, Rng, What};
use store::{Intent, IntentState};

use crate::record::every_task;
use crate::scenario::Scenario;

/// Between the last look and the write there is always a short time.
const GAP: i64 = 15;

/// Two linked tasks, the one with the smaller id first.
type Pair = (Id, Id);

/// What the user has deleted and may want back.
#[derive(Debug)]
pub struct Deletions {
    rng: Rng,
    /// Undoing one of these brings tasks back.
    deleted: Vec<UndoToken>,
    /// Undoing one of these deletes them again.
    back: Vec<UndoToken>,
}

fn pair(first: &Id, second: &Id) -> Pair {
    let (first, second) = (first.clone(), second.clone());
    if first < second { (first, second) } else { (second, first) }
}

/// The tasks of a link in the log.
fn ends(effect: &Effect) -> Option<Pair> {
    let end = |name: &str| {
        let change = effect.changes.iter().find(|change| change.field == name)?;
        change.to.as_str().or(change.from.as_str()).map(Id::from)
    };
    Some(pair(&end("predecessorId")?, &end("successorId")?))
}

impl Scenario {
    /// Lets the user delete and restore linked tasks as well, with random numbers of their own, so
    /// that all else stays as it is without that.
    pub fn with_deletions(mut self, seed: u64) -> Self {
        let rng = Rng::stream(seed, 6);
        self.deletions = Some(Deletions { rng, deleted: Vec::new(), back: Vec::new() });
        self
    }

    /// Something with deletions, now and then.
    pub fn act_on_deletions(&mut self) {
        let Some(mut own) = self.deletions.take() else { return };
        match own.rng.below(100) {
            0..12 => self.delete_linked(&mut own),
            12..18 => self.delete_and_undo(&mut own),
            18..34 if !own.deleted.is_empty() => {
                let token = own.deleted.swap_remove(own.rng.below(own.deleted.len()));
                own.back.extend(self.undo_this(token));
            }
            34..38 if !own.back.is_empty() => {
                let token = own.back.swap_remove(own.rng.below(own.back.len()));
                own.deleted.extend(self.undo_this(token));
            }
            _ => {}
        }
        self.deletions = Some(own);
    }

    /// In the end the user wants most of it back.
    pub fn bring_most_back(&mut self) {
        let Some(mut own) = self.deletions.take() else { return };
        own.rng.shuffle(&mut own.deleted);
        for token in std::mem::take(&mut own.deleted) {
            if own.rng.chance(0.8) {
                self.undo_this(token);
                self.run.pass([0, 0, 1, 3, 60][own.rng.below(5)]);
            }
        }
        self.deletions = Some(own);
    }

    pub fn undo_this(&mut self, token: UndoToken) -> Option<UndoToken> {
        if self.deletions.is_some() && self.moves_deleted(token) {
            return None;
        }
        self.as_user(|own| {
            let now = own.run.now();
            let undone = own.run.store().undo(token, now);
            own.run.step(sync::Input::Tick);
            let undo = undone.ok().map(|(receipt, _)| receipt.undo)?;
            own.undone.insert(token.0, undo.0);
            Some(undo)
        })
    }

    /// Whether an action gave dates to a task that is deleted now. Such an edit cannot be undone
    /// before the task is back: nothing happens then, and the task comes back with those dates.
    fn moves_deleted(&self, action: UndoToken) -> bool {
        let view = self.run.view();
        self.run.edits().iter().filter(|edit| edit.action == action.0).any(|edit| {
            matches!(edit.edit, Edit::SetSchedule(task, _) if view.task(task).unwrap().is_none())
        })
    }

    /// Whether what the user did in an action still counts. An undo can be undone as well.
    fn counts(&self, action: i64) -> bool {
        self.undone.get(&action).is_none_or(|undo| !self.counts(*undo))
    }

    /// One to three tasks that hang together, in one action or in several.
    fn delete_linked(&mut self, own: &mut Deletions) {
        let mut chosen = self.some_linked(&mut own.rng);
        own.rng.shuffle(&mut chosen);
        chosen.truncate(1 + own.rng.below(3));
        let edits: Vec<Edit> = chosen.into_iter().map(Edit::DeleteTask).collect();
        let actions = if own.rng.chance(0.5) {
            vec![edits]
        } else {
            edits.into_iter().map(|edit| vec![edit]).collect()
        };
        for edits in actions {
            if let Ok(receipt) = self.as_user(|own| own.run.try_submit_all(edits)) {
                own.deleted.push(receipt.undo);
            }
            self.run.pass([0, 0, 1, 2, 30][own.rng.below(5)]);
        }
    }

    /// Nobody does anything in between, so what the user saw before is what they see after it.
    fn delete_and_undo(&mut self, own: &mut Deletions) {
        let Some(task) = self.some_linked(&mut own.rng).first().copied() else { return };
        let before = self.links_in_wrike(task);
        let Ok(receipt) = self.as_user(|own| own.run.try_submit(Edit::DeleteTask(task))) else {
            return;
        };
        self.run.pass([0, 1, 2, 5, 40, 700][own.rng.below(6)]);
        own.back.extend(self.undo_this(receipt.undo));
        let view = self.run.view();
        let Some(detail) = view.detail(task).unwrap() else { return };
        // An old answer can hide a link that was just made, whether its task is deleted or not.
        let in_doubt = view.doubtful_links(&[task]).unwrap();
        for link in before.into_iter().filter(|link| !in_doubt.contains(&link.id)) {
            let is_shown = |task| view.task(task).unwrap().is_some();
            let is_there = detail.links.iter().any(|(there, _)| {
                (there.predecessor, there.successor) == (link.predecessor, link.successor)
            });
            assert!(
                is_there || !is_shown(link.predecessor) || !is_shown(link.successor),
                "{link:?} is not there after the undo: {:#?}",
                self.edits_of_link(link.id)
            );
        }
    }

    /// The links of a task that are on the screen and really there.
    fn links_in_wrike(&self, task: TaskId) -> Vec<Link> {
        let (view, world) = (self.run.view(), self.run.sim.world());
        let there: BTreeSet<Id> = world.dependencies().into_iter().map(|link| link.id).collect();
        let shown = view.detail(task).unwrap().into_iter().flat_map(|detail| detail.links);
        let links = shown.map(|(link, _)| link);
        let is_there = |link: &Link| {
            let id = view.remote_id(store::Entity::Link(link.id)).unwrap();
            id.is_some_and(|id| there.contains(&id))
        };
        links.filter(is_there).collect()
    }

    fn some_linked(&self, rng: &mut Rng) -> Vec<TaskId> {
        let mut tasks: Vec<TaskId> = every_task(&self.run).iter().map(|task| task.id).collect();
        rng.shuffle(&mut tasks);
        // Those with links are more interesting.
        let first = tasks.iter().find(|task| self.linked_with(**task).len() > 1);
        first.map(|task| self.linked_with(*task)).unwrap_or_default()
    }

    fn edits_of_link(&self, link: LinkId) -> Vec<Intent> {
        let mut edits = self.run.edits();
        edits.retain(|edit| edit.entity == store::Entity::Link(link));
        edits
    }

    /// Links that went with a task are back with it, unless somebody did not want that, and none of
    /// them has moved anything.
    pub fn check_links(&self) {
        let edits = self.run.edits();
        let effects = self.run.sim.log().effects();
        let mut cut: BTreeMap<Pair, &Effect> = BTreeMap::new();
        for effect in effects.iter().filter(|effect| effect.entity == Entity::Dependency) {
            let Some(ends) = ends(effect) else { continue };
            let is_made = matches!(self.request(effect.no), Some(Request::CreateDependency { .. }));
            if effect.what == What::Created && effect.by_client && is_made {
                self.check_was_cut(effect, &ends, &edits);
            }
            let is_cut = effect.what == What::Deleted
                && effect.by_client
                && matches!(self.request(effect.no), Some(Request::DeleteTask { .. }));
            if is_cut && !self.is_too_new(effect) {
                cut.insert(ends, effect);
            } else if let Some(cut) = cut.remove(&ends)
                && effect.what == What::Created
            {
                self.check_same_link(cut, effect, &ends, &edits);
            }
        }
        self.check_none_is_double();
        for (ends, deletion) in cut {
            if self.is_wanted_back(&ends, deletion, &edits) {
                let links: Vec<_> = edits.iter().filter(|e| self.is_about(e, &ends)).collect();
                panic!(
                    "the link between {ends:?} was cut at {} and is not back.\n{links:#?}{}",
                    deletion.at,
                    self.history(&ends)
                );
            }
        }
        for effect in effects.iter().filter(|e| e.what == What::Rescheduled && e.by_client) {
            self.check_moved_by_a_link(effect, &edits);
        }
    }

    /// Whether a colleague made a link right before the user deleted one of its tasks, so that
    /// nobody has seen it here. A subtask is not read before its parent task is deleted. What is new
    /// there comes with the next look for changes.
    fn is_too_new(&self, cut: &Effect) -> bool {
        let log = self.run.sim.log();
        let made = |effect: &&Effect| effect.id == cut.id && effect.what == What::Created;
        let Some(made) = log.effects().iter().find(made).filter(|made| !made.by_client) else {
            return false;
        };
        let last = cut.at.as_second() - GAP;
        if last <= made.at.as_second() + self.lag || self.was_unreadable(cut) {
            return true;
        }
        let ends = ends(cut);
        let is_own = |id: &Id| ends.as_ref().is_some_and(|(a, b)| a == id || b == id);
        let is_of_subtask =
            matches!(self.request(cut.no), Some(Request::DeleteTask { id }) if !is_own(id));
        let has_told = |entry: &Entry| {
            entry.result.is_ok()
                && match &entry.call {
                    Call::Client(Request::GetTasks { ids, .. }) => ids.iter().any(is_own),
                    Call::Client(Request::ListTasks { .. }) => true,
                    _ => false,
                }
        };
        let known = made.at.as_second() + self.list_lag..=last;
        let mut looks = log.entries().iter().filter(|look| known.contains(&look.at.as_second()));
        is_of_subtask && !looks.any(has_told)
    }

    /// Whether Wrike has only given errors for a link until it was cut. A deletion does not wait
    /// forever for that.
    fn was_unreadable(&self, cut: &Effect) -> bool {
        let entries = self.run.sim.log().entries().iter().take_while(|entry| entry.no < cut.no);
        let answers: Vec<bool> = entries
            .filter(|entry| {
                matches!(&entry.call, Call::Client(Request::GetDependencies { ids }) if ids.contains(&cut.id))
            })
            .map(|entry| entry.result.is_ok())
            .collect();
        !answers.is_empty() && !answers.contains(&true)
    }

    /// What happened to the link between two tasks before one of these events, the last one first.
    fn before<'a>(&'a self, event: &'a Effect, ends: &'a Pair) -> impl Iterator<Item = &'a Effect> {
        let effects = self.run.sim.log().effects();
        let at = effects.iter().position(|effect| std::ptr::eq(effect, event)).unwrap();
        effects[..at].iter().rev().filter(move |effect| {
            effect.entity == Entity::Dependency && self::ends(effect).as_ref() == Some(ends)
        })
    }

    /// Whether the user wanted this very link, and it does not just come back with a task: they drew
    /// it or were asked about it, after the last one was gone or without getting one for it before.
    fn is_drawn(&self, made: &Effect, ends: &Pair, edits: &[Intent]) -> bool {
        let gone = self.before(made, ends).find(|effect| effect.what == What::Deleted);
        let last =
            self.before(made, ends).find(|effect| effect.what == What::Created && effect.by_client);
        let record = self.record.as_ref().unwrap();
        let mut links = edits
            .iter()
            .filter(|edit| matches!(edit.edit, Edit::AddLink { .. }) && self.is_about(edit, ends));
        links.any(|edit| {
            record.wanted_link_at(edit.id).into_iter().any(|at| {
                at <= made.at
                    && (gone.is_none_or(|gone| gone.at <= at)
                        || last.is_none_or(|last| last.at < at))
            })
        })
    }

    /// The other way round: a link that comes back was cut by a deletion of the user, and the user
    /// has undone that deletion.
    fn check_was_cut(&self, made: &Effect, ends: &Pair, edits: &[Intent]) {
        if self.is_drawn(made, ends, edits) {
            return;
        }
        let mut before = self.before(made, ends);
        let mut cut = before.next().filter(|last| last.what == What::Deleted);
        // Wrike itself may bring the link back with its task. If a colleague removes it right after
        // that, nobody here has seen it in between.
        if let Some(removed) = cut.filter(|cut| !cut.by_client)
            && let Some(back) = before.next().filter(|back| back.by_client)
            && !matches!(self.request(back.no), Some(Request::CreateDependency { .. }))
            && removed.at.as_second() - back.at.as_second() <= GAP + self.lag
        {
            cut = before.next();
        }
        let effects = self.run.sim.log().effects();
        // If somebody else has deleted the task, the user decides about its links. Only right
        // before our own request nobody can know that.
        let is_ours = |cut: &Effect| {
            let time = cut.at.as_second();
            let mut entries = self.run.sim.log().entries().iter();
            cut.by_client
                || entries.any(|entry| {
                    matches!(&entry.call, Call::Client(Request::DeleteTask { .. }))
                        && (time..=time + GAP + self.lag).contains(&entry.at.as_second())
                })
        };
        let is_undone = |cut: &Effect| {
            // What the same request took away, subtasks included.
            let gone = effects.iter().filter(|effect| {
                effect.entity == Entity::Task
                    && effect.what == What::Deleted
                    && (effect.no, effect.at, effect.by_client) == (cut.no, cut.at, cut.by_client)
            });
            let gone: Vec<&Id> = gone.map(|effect| &effect.id).collect();
            let mut back = effects.iter().filter(|effect| {
                effect.what == What::Restored
                    && gone.contains(&&effect.id)
                    && [&ends.0, &ends.1].contains(&&effect.id)
                    && (cut.at..=made.at).contains(&effect.at)
            });
            back.any(|back| {
                back.by_client || gone.iter().any(|id| self.wants_back(id, cut, made, edits))
            })
        };
        assert!(
            cut.is_some_and(|cut| is_ours(cut) && is_undone(cut)),
            "a link between {ends:?} was made at {}, but no undone deletion had cut it: {cut:?}{}",
            made.at,
            self.history(ends)
        );
    }

    /// Whether the user has restored a task between two events, although a colleague was faster.
    fn wants_back(&self, id: &Id, from: &Effect, to: &Effect, edits: &[Intent]) -> bool {
        let task = self.run.view().task_by_remote(id).unwrap();
        let record = self.record.as_ref().unwrap();
        edits.iter().any(|edit| {
            matches!(edit.edit, Edit::RestoreTask(of) if Some(of) == task)
                && record.made_at(edit.id).is_some_and(|at| (from.at..=to.at).contains(&at))
        })
    }

    /// A link that was made again is like the one that was cut.
    fn check_same_link(&self, cut: &Effect, made: &Effect, ends: &Pair, edits: &[Intent]) {
        if !made.by_client || self.is_drawn(made, ends, edits) {
            return;
        }
        for name in ["relationType", "lagTime", "predecessorId", "successorId"] {
            let find = |effect: &Effect| {
                let change = effect.changes.iter().find(|change| change.field == name).cloned();
                change.map(|change| if change.to.is_null() { change.from } else { change.to })
            };
            assert_eq!(find(cut), find(made), "{name} of a link{}", self.history(ends));
        }
    }

    /// There is at most one link between two tasks, in Wrike and on the screen.
    fn check_none_is_double(&self) {
        let mut there = BTreeSet::new();
        for link in self.run.sim.world().dependencies() {
            let ends =
                pair(link.predecessor_id.as_ref().unwrap(), link.successor_id.as_ref().unwrap());
            assert!(there.insert(ends.clone()), "two links{}", self.history(&ends));
        }
        let view = self.run.view();
        for task in every_task(&self.run) {
            let links = view.detail(task.id).unwrap().unwrap().links;
            let others: Vec<TaskId> = links.iter().map(|(_, other)| other.id).collect();
            let different: BTreeSet<TaskId> = others.iter().copied().collect();
            assert_eq!(others.len(), different.len(), "two links to one task: {links:#?}");
        }
    }

    /// Whether an edit makes or removes a link between two tasks.
    fn is_about(&self, edit: &Intent, ends: &Pair) -> bool {
        let view = self.run.view();
        let remote = |task| view.remote_id(store::Entity::Task(task)).unwrap();
        match edit.edit {
            Edit::AddLink { predecessor, successor, .. } => {
                matches!((remote(predecessor), remote(successor)),
                    (Some(first), Some(second)) if pair(&first, &second) == *ends)
            }
            Edit::RemoveLink(link) => view.link_ends(link).unwrap().is_some_and(|(a, b)| {
                matches!((remote(a), remote(b)),
                    (Some(first), Some(second)) if pair(&first, &second) == *ends)
            }),
            _ => false,
        }
    }

    /// Whether a link that a deletion of the user has cut has to be there again.
    fn is_wanted_back(&self, ends: &Pair, deletion: &Effect, edits: &[Intent]) -> bool {
        let world = self.run.sim.world();
        let effects = self.run.sim.log().effects();
        for end in [&ends.0, &ends.1] {
            let is_live = |task: api::wire::Task| {
                task.scope.as_ref().is_some_and(|scope| !scope.is_deleted())
            };
            if !world.task(end).is_some_and(is_live) {
                return false;
            }
            // Once a colleague has brought a task back, its links are not the user's business.
            let mut back =
                effects.iter().filter(|effect| effect.id == *end && effect.what == What::Restored);
            if back.any(|back| back.at >= deletion.at && !back.by_client) {
                return false;
            }
        }
        if self.was_unseen(ends, deletion, edits) {
            return false;
        }
        // The task came back without an undo, along with its parent task. The user can also have
        // deleted the one at the other end, and not have undone that.
        let is_away = matches!(self.request(deletion.no),
            Some(Request::DeleteTask { id }) if self.is_still_deleted(id, edits, false));
        if is_away || [&ends.0, &ends.1].iter().any(|end| self.is_still_deleted(end, edits, true)) {
            return false;
        }
        // The user has made this link and taken that back while the task was away.
        let made = |edit: &&Intent| {
            matches!(edit.edit, Edit::AddLink { .. })
                && !edit.comes_back
                && self.is_about(edit, ends)
        };
        if edits.iter().rfind(made).is_some_and(|made| !self.counts(made.action)) {
            return false;
        }
        // The user was asked, or has removed it.
        let decided = |edit: &Intent| self.record.as_ref().unwrap().was_asked(edit.id);
        let about = || edits.iter().filter(|edit| self.is_about(edit, ends));
        !about().any(|edit| {
            decided(edit)
                || matches!(edit.edit, Edit::RemoveLink(_)) && edit.state != IntentState::Canceled
        })
    }

    /// Whether the user deleted a task when one of these was not loaded yet, as in the first
    /// minutes. It can be a subtask, and then nobody here knew that it was there.
    fn was_unseen(&self, ends: &Pair, deletion: &Effect, edits: &[Intent]) -> bool {
        let Some(Request::DeleteTask { id }) = self.request(deletion.no) else { return false };
        let view = self.run.view();
        let task = view.task_by_remote(id).unwrap();
        let entries = self.run.sim.log().entries().iter().take_while(|e| e.no < deletion.no);
        let is_same = |call: &Call| matches!(call, Call::Client(Request::DeleteTask { id: other }) if other == id);
        let before = entries.filter(|e| is_same(&e.call) && e.result.is_ok()).count();
        let mut own = edits.iter().filter(|edit| {
            matches!(edit.edit, Edit::DeleteTask(of) if Some(of) == task) && edit.attempts > 0
        });
        let Some(edit) = own.nth(before) else { return false };
        let record = self.record.as_ref().unwrap();
        [&ends.0, &ends.1].into_iter().any(|end| {
            let end = view.task_by_remote(end).unwrap();
            end.is_none_or(|end| !record.had_seen(end, edit.id))
        })
    }

    /// Whether the user has deleted a task and wanted nothing else since.
    fn is_still_deleted(&self, id: &Id, edits: &[Intent], only_sent: bool) -> bool {
        let task = self.run.view().task_by_remote(id).unwrap();
        let of_task = |edit: &&Intent| match edit.edit {
            Edit::DeleteTask(of) | Edit::RestoreTask(of) => {
                Some(of) == task && edit.state != IntentState::Canceled
            }
            _ => false,
        };
        edits.iter().rfind(of_task).is_some_and(|last| {
            matches!(last.edit, Edit::DeleteTask(_))
                && self.counts(last.action)
                && (!only_sent || last.attempts > 0 && last.state == IntentState::Acknowledged)
        })
    }

    /// A link that comes back leaves all dates alone, or the user has agreed.
    fn check_moved_by_a_link(&self, effect: &Effect, edits: &[Intent]) {
        let Some(Request::CreateDependency { of, dependency }) = self.request(effect.no) else {
            return;
        };
        let Item::Task(of) = of else { return };
        let (OtherEnd::Predecessor(other) | OtherEnd::Successor(other)) = &dependency.other;
        let ends = pair(of, other);
        let effects = self.run.sim.log().effects();
        let made = effects.iter().find(|made| {
            (made.no, made.entity, made.what) == (effect.no, Entity::Dependency, What::Created)
                && made.by_client
        });
        if made.is_none_or(|made| self.is_drawn(made, &ends, edits)) {
            return;
        }
        // Somebody else can have changed the dates after the last look.
        let left = self.left(effect.no).unwrap_or(effect.at).as_second();
        let was_quick = self.run.sim.log().effects().iter().any(|other| {
            other.entity == Entity::Task
                && [&ends.0, &ends.1].contains(&&other.id)
                && !other.by_client
                && matches!(other.what, What::Changed | What::Rescheduled)
                && (left - GAP - self.lag..=effect.at.as_second()).contains(&other.at.as_second())
        });
        assert!(
            was_quick,
            "a link between {ends:?} came back at {} and moved {:?}: {:?}{}",
            effect.at,
            effect.id,
            effect.changes,
            self.history(&ends)
        );
    }

    /// What happened to two tasks and their link, for the message of a failure.
    fn history(&self, ends: &Pair) -> String {
        let log = self.run.sim.log();
        let view = self.run.view();
        let id = |end: &Id| view.task_by_remote(end).unwrap();
        let mut lines = vec![format!("\n{:?} and {:?}", id(&ends.0), id(&ends.1))];
        for effect in log.effects() {
            let is_link =
                effect.entity == Entity::Dependency && self::ends(effect).as_ref() == Some(ends);
            if is_link || effect.id == ends.0 || effect.id == ends.1 {
                let who = if effect.by_client { "we" } else { "a colleague" };
                let what = (&effect.what, &effect.id);
                lines.push(format!("{} {} {who}: {what:?}", effect.at, effect.no));
                for change in effect.changes.iter().filter(|change| change.field == "dates") {
                    lines.push(format!("    {} -> {}", change.from, change.to));
                }
            }
        }
        let tasks = [id(&ends.0), id(&ends.1)].map(|task| task.map(store::Entity::Task));
        for edit in self.run.edits() {
            let names_one = tasks.iter().flatten().any(|task| edit.names.contains(task));
            if names_one && !matches!(edit.edit, Edit::SetTitle(..) | Edit::SetDescription(..)) {
                let Intent { id, edit, state, action, created, .. } = edit;
                lines.push(format!("{id:?} of {action} at {created}: {edit:?} {state:?}"));
            }
        }
        for entry in log.entries() {
            if let Call::Client(request) = &entry.call
                && matches!(
                    request,
                    Request::CreateDependency { .. }
                        | Request::DeleteTask { .. }
                        | Request::ListDependencies { .. }
                )
            {
                let text = format!("{} {} {request:?} {:?}", entry.at, entry.no, entry.result);
                lines.push(text.chars().take(300).collect());
            }
        }
        lines.join("\n")
    }
}
