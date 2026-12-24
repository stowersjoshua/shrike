//! What must be true of links that went with a deleted task, whatever everybody did.
//!
//! This only knows the log of the simulator, what the user did, and what they were asked. For each
//! link that the application made there is the edit that it was made for, so nothing else that was
//! done to the same two tasks can excuse it.

use std::collections::{BTreeMap, BTreeSet};

use api::request::{Item, OtherEnd, TaskScope};
use api::{Id, InstantRange, Request};
use model::{Edit, TaskId};
use sim::{Call, Effect, Entity, Entry, What};
use store::{Intent, IntentState};

use crate::record::{Wish, every_task};
use crate::scenario::Scenario;

/// Between the last look and the write there is always a short time.
const GAP: i64 = 15;
/// A link that a colleague makes and removes this soon after the task is back is never seen.
const UNSEEN: i64 = 10 * 60;

/// Two linked tasks, the one with the smaller id first.
type Pair = (Id, Id);

fn pair(first: &Id, second: &Id) -> Pair {
    let (first, second) = (first.clone(), second.clone());
    if first < second { (first, second) } else { (second, first) }
}

/// The tasks of a link in the log.
pub fn ends(effect: &Effect) -> Option<Pair> {
    let end = |name: &str| {
        let change = effect.changes.iter().find(|change| change.field == name)?;
        change.to.as_str().or(change.from.as_str()).map(Id::from)
    };
    Some(pair(&end("predecessorId")?, &end("successorId")?))
}

fn has(ends: &Pair, id: &Id) -> bool {
    ends.0 == *id || ends.1 == *id
}

impl Scenario {
    /// Links that went with a task are back with it, or the user was asked. None was made that
    /// somebody else had a hand in, and none has moved anything, without asking.
    pub fn check_links(&self) {
        let edits = self.run.edits();
        let effects = self.run.sim.log().effects();
        let mut cut: BTreeMap<Pair, &Effect> = BTreeMap::new();
        for effect in effects.iter().filter(|effect| effect.entity == Entity::Dependency) {
            let Some(ends) = ends(effect) else { continue };
            let is_made = matches!(self.request(effect.no), Some(Request::CreateDependency { .. }));
            if effect.what == What::Created && effect.by_client && is_made {
                self.check_was_cut(effect, &ends);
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
            assert!(
                !self.is_owed(&ends, deletion, &edits),
                "the link between {ends:?} was cut at {} and is not back.{}",
                deletion.at,
                self.history(&ends)
            );
        }
        for effect in effects.iter().filter(|e| e.what == What::Rescheduled && e.by_client) {
            self.check_moved_by_a_link(effect);
        }
    }

    /// What the user has said about the link that a request of the application makes.
    fn wish(&self, no: u64) -> Wish {
        let log = self.run.sim.log().entries().iter();
        let entry = log
            .filter(|entry| matches!(entry.call, Call::Client(_)))
            .find(|entry| entry.no == no)
            .unwrap();
        let is_it = |request: &Request| matches!(&entry.call, Call::Client(own) if own == request);
        let sent = self.run.sent.iter().find(|sent| sent.at == entry.at && is_it(&sent.request));
        self.record.as_ref().unwrap().wish(sent.unwrap().link.unwrap())
    }

    /// Whether a colleague made a link right before the user deleted one of its tasks, so that
    /// nobody has seen it here. A subtask is not read before its parent task is deleted. What is new
    /// there comes with the next list that names it.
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
        let own = ends(cut).map(|ends| [ends.0, ends.1]).into_iter().flatten();
        let own: Vec<Id> = own.collect();
        let is_own = |id: &Id| own.contains(id);
        let is_of_subtask =
            matches!(self.request(cut.no), Some(Request::DeleteTask { id }) if !is_own(id));
        // A link does not count as a change of its tasks. A list of what has changed only names them
        // if something else has.
        let has_changed = |range: &InstantRange, look: &Entry| {
            log.effects().iter().any(|change| {
                change.entity == Entity::Task
                    && is_own(&change.id)
                    && range.start.is_some_and(|start| change.at >= start)
                    && change.at.as_second() + self.list_lag <= look.at.as_second()
            })
        };
        let has_told = |entry: &Entry| {
            entry.result.is_ok()
                && match &entry.call {
                    Call::Client(Request::GetTasks { ids, .. }) => ids.iter().any(is_own),
                    Call::Client(Request::ListTasks { scope, query }) => {
                        // The list of a folder says nothing about a task that is not in it.
                        let in_folder = match scope {
                            TaskScope::Account => true,
                            TaskScope::Space { id, .. } | TaskScope::Folder { id, .. } => {
                                own.iter().any(|end| self.was_ever_in(end, id))
                            }
                        };
                        let range = query.updated_date.as_ref();
                        in_folder && range.is_none_or(|range| has_changed(range, entry))
                    }
                    _ => false,
                }
        };
        let known = made.at.as_second() + self.list_lag..=last;
        let mut looks = log.entries().iter().filter(|look| known.contains(&look.at.as_second()));
        is_of_subtask && !looks.any(has_told)
    }

    /// Whether a task can have been in a folder or below it at any time, by itself or with a parent
    /// task. When something was moved is not looked at, so this rather says yes.
    fn was_ever_in(&self, task: &Id, folder: &Id) -> bool {
        let world = self.run.sim.world();
        let mut above = vec![task.clone()];
        let mut next = 0;
        while let Some(id) = above.get(next).cloned() {
            next += 1;
            let mut found: Vec<Id> = Vec::new();
            if let Some(task) = world.task(&id) {
                found.extend(task.parent_ids.into_iter().chain(task.super_task_ids).flatten());
            }
            found.extend(world.folders().into_iter().filter_map(|row| {
                row.child_ids.is_some_and(|below| below.contains(&id)).then_some(row.id)
            }));
            for effect in self.run.sim.log().effects().iter().filter(|effect| effect.id == id) {
                let places = ["parentIds", "superTaskIds"];
                for change in effect.changes.iter().filter(|c| places.contains(&&*c.field)) {
                    let all = [&change.from, &change.to].into_iter().filter_map(|v| v.as_array());
                    found.extend(all.flatten().filter_map(|id| id.as_str()).map(Id::from));
                }
            }
            found.retain(|id| !above.contains(id));
            found.dedup();
            above.extend(found);
        }
        above.contains(folder)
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

    /// A link that comes back without a question was cut by a deletion of the user, and it was the
    /// user who brought the task back. Nobody else has touched the link or its tasks since, as far
    /// as anybody could see.
    fn check_was_cut(&self, made: &Effect, ends: &Pair) {
        if self.wish(made.no) != Wish::Silent {
            return;
        }
        let effects = self.run.sim.log().effects();
        let at = effects.iter().position(|effect| std::ptr::eq(effect, made)).unwrap();
        let before = &effects[..at];
        let left = self.left(made.no).unwrap().as_second();
        let quick = GAP + self.lag;
        let fail = |why: &str| {
            panic!(
                "a link between {ends:?} was made at {} without a question, but {why}{}",
                made.at,
                self.history(ends)
            )
        };
        let is_link = |effect: &&Effect| {
            effect.entity == Entity::Dependency && self::ends(effect).as_ref() == Some(ends)
        };
        // Whether a request of the user asked for the same, if something else was only a moment
        // faster: a colleague, or the deletion of the parent task.
        let is_same = |effect: &Effect, asks: &dyn Fn(&Request) -> bool| {
            let time = effect.at.as_second();
            self.run.sim.log().entries().iter().any(|entry| {
                matches!(&entry.call, Call::Client(request) if asks(request))
                    && entry.result.is_ok()
                    && (time..=time + quick).contains(&entry.at.as_second())
            })
        };
        // Of a deletion by the user, one of the two tasks itself.
        let own_cut = |effect: &Effect| {
            let request = self.request(effect.no).filter(|_| effect.by_client);
            let is_for = |request: &Request, end: &Id| matches!(request, Request::DeleteTask { id } if id == end);
            let mut ends = [&ends.0, &ends.1].into_iter().filter(|_| effect.what == What::Deleted);
            let direct =
                ends.clone().find(|end| request.is_some_and(|request| is_for(request, end)));
            direct.or_else(|| ends.find(|end| is_same(effect, &|request| is_for(request, end))))
        };
        let mut links = before.iter().filter(is_link).rev();
        let Some((cut, task)) = links.find_map(|link| own_cut(link).map(|task| (link, task)))
        else {
            fail("the user has not deleted one of its tasks");
            return;
        };
        let place = |of: &Effect| before.iter().position(|effect| std::ptr::eq(effect, of));
        let since = &before[place(cut).unwrap() + 1..];
        let of_task = |what: What, id: &Id| {
            let id = id.clone();
            since.iter().filter(move |effect| effect.id == id && effect.what == what)
        };
        let is_ours = |back: &Effect| {
            back.by_client
                || is_same(back, &|request| {
                    matches!(request, Request::UpdateTask { id, change }
                        if *id == back.id && change.restore == Some(true))
                })
        };
        let Some(back) = of_task(What::Restored, task).find(|back| is_ours(back)) else {
            fail("the user has not brought its task back");
            return;
        };
        // If a colleague deletes and restores the other task while this one is away, nothing becomes
        // of the link. The same if it had gone along with a parent task that the user deleted: Wrike
        // has no links to a task that is away, so there was none that anybody could have removed.
        let was_ours = |back: &Effect| {
            let before = &before[..place(back).unwrap()];
            let gone = before.iter().rfind(|e| e.id == back.id && e.what == What::Deleted);
            gone.is_some_and(|gone| gone.by_client)
        };
        let away = of_task(What::Restored, task).next().and_then(place).unwrap();
        for id in [&ends.0, &ends.1] {
            for other in of_task(What::Restored, id).filter(|other| was_ours(other)) {
                let was_away = id != task && place(other).unwrap() < away;
                if !is_ours(other) && !was_away && other.at.as_second() + quick < left {
                    fail("a colleague has restored one of its tasks");
                }
            }
        }
        // The user can delete and restore it again meanwhile, so count from the last time.
        let last = [&ends.0, &ends.1].into_iter().flat_map(|id| of_task(What::Restored, id));
        let last = last.map(|back| back.at.as_second()).max().unwrap_or(back.at.as_second());
        for link in since.iter().filter(is_link).filter(|link| !link.by_client) {
            // How long both tasks were there when the colleague did that, not only the last time.
            let near = |what: What| {
                let all = [&ends.0, &ends.1].into_iter().flat_map(move |id| of_task(what, id));
                all.map(|effect| effect.at.as_second()).collect::<Vec<_>>()
            };
            let at = link.at.as_second();
            let begin = near(What::Restored).into_iter().filter(|time| *time <= at).max();
            let end = near(What::Deleted).into_iter().filter(|time| *time >= at).min();
            let stay = end.unwrap_or(left) - begin.unwrap_or(at);
            if stay > UNSEEN + quick {
                fail("a colleague has touched it while both tasks were there for long");
            }
            if left - last > UNSEEN + quick || link.at < back.at {
                fail("a colleague has touched it");
            }
        }
    }

    /// A link that was made again is like the one that was cut, unless the user has changed it. If
    /// there was a question, it can also be an earlier one.
    fn check_same_link(&self, cut: &Effect, made: &Effect, ends: &Pair, edits: &[Intent]) {
        let is_made = matches!(self.request(made.no), Some(Request::CreateDependency { .. }));
        if !made.by_client || !is_made || self.wish(made.no) == Wish::Drawn {
            return;
        }
        let record = self.record.as_ref().unwrap();
        let mut changes = edits.iter().filter(|edit| {
            matches!(edit.edit, Edit::ChangeLink { .. }) && self.is_about(edit, ends)
        });
        if changes.any(|edit| record.made_at(edit.id).is_some_and(|at| at >= cut.at)) {
            return;
        }
        let values = |effect: &Effect| {
            ["relationType", "lagTime", "predecessorId", "successorId"].map(|name| {
                let change = effect.changes.iter().find(|change| change.field == name).cloned();
                change.map(|change| if change.to.is_null() { change.from } else { change.to })
            })
        };
        let effects = self.run.sim.log().effects().iter();
        let earlier = effects.take_while(|effect| !std::ptr::eq(*effect, made)).filter(|effect| {
            effect.entity == Entity::Dependency
                && effect.what == What::Deleted
                && self::ends(effect).as_ref() == Some(ends)
        });
        let known: Vec<_> = match self.wish(made.no) {
            Wish::Silent => vec![values(cut)],
            _ => earlier.map(values).collect(),
        };
        let made = values(made);
        assert!(known.contains(&made), "{made:?} is not like {known:?}{}", self.history(ends));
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

    /// Whether an edit is about a link between two tasks.
    fn is_about(&self, edit: &Intent, ends: &Pair) -> bool {
        let view = self.run.view();
        let remote = |task| view.remote_id(store::Entity::Task(task)).unwrap();
        let tasks = match edit.edit {
            Edit::AddLink { predecessor, successor, .. } => Some((predecessor, successor)),
            Edit::RemoveLink(link) | Edit::ChangeLink { link, .. } => view.link_ends(link).unwrap(),
            _ => None,
        };
        tasks.is_some_and(|(first, second)| {
            matches!((remote(first), remote(second)),
                (Some(first), Some(second)) if pair(&first, &second) == *ends)
        })
    }

    /// Whether the user has undone a deletion that has cut a link, so that it has to be there again
    /// or there has to be a question, now that both tasks are.
    fn is_owed(&self, ends: &Pair, deletion: &Effect, edits: &[Intent]) -> bool {
        let world = self.run.sim.world();
        let is_there = |end: &Id| {
            let task = world.task(end);
            task.and_then(|task| task.scope).is_some_and(|scope| !scope.is_deleted())
        };
        let Some(Request::DeleteTask { id }) = self.request(deletion.no) else { return false };
        let edit = self.edit_of(id, deletion, edits);
        if !is_there(&ends.0)
            || !is_there(&ends.1)
            || edit.is_some_and(|edit| self.was_unseen(ends, edit))
        {
            return false;
        }
        // The user has not undone that deletion, or still wants one of the tasks deleted. A
        // colleague or the parent task has brought it back. If the user had restored the other one
        // before that, the link has waited.
        let deleted = match edit {
            Some(edit) if self.counts(edit.action) => Some(id),
            _ => [&ends.0, &ends.1].into_iter().find(|end| self.is_still_deleted(end, edits)),
        };
        if deleted.is_some_and(|id| !self.has_waited(id, ends, deletion, edits)) {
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
        // The user was asked since, or has removed this link and not an earlier one.
        let record = self.record.as_ref().unwrap();
        let effects = self.run.sim.log().effects().iter();
        let begin = effects
            .filter(|effect| effect.id == deletion.id && effect.what == What::Created)
            .map(|made| made.at)
            .next();
        let is_removed = |edit: &Intent| {
            matches!(edit.edit, Edit::RemoveLink(_))
                && edit.state != IntentState::Canceled
                && record.made_at(edit.id).is_some_and(|at| begin.is_none_or(|begin| at >= begin))
        };
        let mut about = edits.iter().filter(|edit| self.is_about(edit, ends));
        !about.any(|edit| {
            record.asked_at(edit.id).is_some_and(|at| at >= deletion.at) || is_removed(edit)
        })
    }

    /// Whether the user has restored one of two tasks after a deletion and before somebody else
    /// restored the other one.
    fn has_waited(&self, id: &Id, ends: &Pair, deletion: &Effect, edits: &[Intent]) -> bool {
        let effects = self.run.sim.log().effects().iter();
        let mut back = effects.filter(|effect| {
            effect.id == *id && effect.what == What::Restored && effect.at >= deletion.at
        });
        let Some(back) = back.next().map(|back| back.at) else { return false };
        let other = if ends.0 == *id { &ends.1 } else { &ends.0 };
        let other = self.run.view().task_by_remote(other).unwrap();
        has(ends, id)
            && edits.iter().any(|edit| {
                let made = self.record.as_ref().unwrap().made_at(edit.id);
                matches!(edit.edit, Edit::RestoreTask(task) if Some(task) == other)
                    && self.counts(edit.action)
                    && made.is_some_and(|at| (deletion.at..back).contains(&at))
            })
    }

    /// Whether the user deleted a task when one of these was not loaded yet, as in the first
    /// minutes. It can be a subtask, and then nobody here knew that it was there.
    fn was_unseen(&self, ends: &Pair, edit: &Intent) -> bool {
        let view = self.run.view();
        let record = self.record.as_ref().unwrap();
        [&ends.0, &ends.1].into_iter().any(|end| {
            let end = view.task_by_remote(end).unwrap();
            end.is_none_or(|end| !record.had_seen(end, edit.id))
        })
    }

    /// The edit that a request to delete a task was for.
    fn edit_of<'a>(&self, id: &Id, deletion: &Effect, edits: &'a [Intent]) -> Option<&'a Intent> {
        let task = self.run.view().task_by_remote(id).unwrap();
        let entries = self.run.sim.log().entries().iter().take_while(|e| e.no < deletion.no);
        let is_same = |call: &Call| matches!(call, Call::Client(Request::DeleteTask { id: other }) if other == id);
        let before = entries.filter(|e| is_same(&e.call) && e.result.is_ok()).count();
        let mut own = edits.iter().filter(|edit| {
            matches!(edit.edit, Edit::DeleteTask(of) if Some(of) == task) && edit.attempts > 0
        });
        own.nth(before)
    }

    /// Whether the user has deleted a task and wanted nothing else since.
    fn is_still_deleted(&self, id: &Id, edits: &[Intent]) -> bool {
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
                && last.attempts > 0
                && last.state == IntentState::Acknowledged
        })
    }

    /// A link that comes back leaves all dates alone, or the user has agreed to that.
    fn check_moved_by_a_link(&self, effect: &Effect) {
        let Some(Request::CreateDependency { of, dependency }) = self.request(effect.no) else {
            return;
        };
        if matches!(self.wish(effect.no), Wish::Drawn | Wish::Agreed { moves: true }) {
            return;
        }
        let Item::Task(of) = of else { return };
        let (OtherEnd::Predecessor(other) | OtherEnd::Successor(other)) = &dependency.other;
        let ends = pair(of, other);
        // Somebody else can have changed the dates after the last look.
        let left = self.left(effect.no).unwrap_or(effect.at).as_second();
        let was_quick = self.run.sim.log().effects().iter().any(|other| {
            other.entity == Entity::Task
                && has(&ends, &other.id)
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
