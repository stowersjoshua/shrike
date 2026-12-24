//! Deciding which edits can go now, and what has to be read for the others.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use api::Id;
use model::{Edit, EditId, TaskId};
use store::{Entity, Intent, IntentState, Store, StoreError, View};

use crate::decide::{FRESH, Judge, Outcome, Verdict};
use crate::job::{Job, Subject};
use crate::line::{Line, Turn, holds};
use crate::moves::{Chains, Earlier, can_move_others};
use crate::translate::{moves_task, shares_request};
use crate::{Engine, MINUTE, Ms, Result};

/// Writes on their way at once.
const PARALLEL_WRITES: usize = 3;
/// Edits to work on at once. The rest waits in the store.
const MOST_AT_ONCE: usize = 60;

/// What to do about the edits as things are now.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// The edits that can be sent, one group per request.
    pub groups: Vec<Vec<EditId>>,
    /// When an edit is due that has to wait.
    pub wake: Option<Ms>,
    /// It holds until this time if nothing happens that has to do with edits.
    pub until: Ms,
}

/// The first half of a plan.
#[derive(Default)]
struct Judged {
    outcomes: Vec<(Arc<Intent>, Outcome)>,
    needs: Vec<(Subject, Ms)>,
    links: BTreeSet<Id>,
    plan: Plan,
    /// Some edits were not looked at closely, although there is room for another request.
    is_partial: bool,
}

impl Engine {
    /// Takes in what became of edits and links.
    pub(crate) fn notice_edits(&mut self, store: &mut Store) -> Result<()> {
        self.push.is_stirred |= self.push.line.refresh(store, self.now, self.wall)?;
        self.push.is_stirred |= self.push.chains.refresh(store)?;
        Ok(())
    }

    /// Settles what can be settled from what we know, notes what has to be read, and returns the
    /// edits that can be sent, one group per request.
    ///
    /// This does nothing if nothing happened that has to do with edits. Otherwise it looks at a
    /// limited number of them, so that a step costs the same however many wait.
    pub(crate) fn settle_edits(&mut self, store: &mut Store) -> Result<Vec<Vec<EditId>>> {
        loop {
            self.notice_edits(store)?;
            if !self.push.is_stirred && self.now < self.push.plan.until {
                if self.options.verify {
                    self.verify_plan(store)?;
                }
                break;
            }
            self.push.is_stirred = false;
            self.push.needs.clear();
            self.follow_moves(store)?;
            self.forget_settled();
            if self.options.verify {
                self.push.line.verify(&store.view(), self.wall)?;
            }
            let judged = self.judge_all(store)?;
            for (subject, since) in judged.needs {
                self.push.need(subject, since);
            }
            self.push.needed_links = judged.links;
            self.push.plan = judged.plan;
            if judged.outcomes.is_empty() {
                break;
            }
            self.carry_out(store, judged.outcomes)?;
            self.push.is_stirred = true;
        }
        if let Some(at) = self.push.plan.wake {
            self.wake_at(at);
        }
        Ok(self.push.plan.groups.clone())
    }

    /// For tests: the same plan must come out if it is made again.
    fn verify_plan(&mut self, store: &Store) -> Result<()> {
        self.push.line.verify(&store.view(), self.wall)?;
        let again = self.judge_all(store)?;
        let plan = &self.push.plan;
        let is_same = again.outcomes.is_empty()
            && again.plan.groups == plan.groups
            && again.plan.wake == plan.wake
            && again.needs.iter().all(|(subject, _)| self.push.needs.contains_key(subject));
        if is_same {
            return Ok(());
        }
        let outcomes: Vec<_> = again.outcomes.iter().map(|(edit, what)| (edit.id, what)).collect();
        Err(StoreError::Damaged(format!(
            "the plan {plan:?} is old, now it is {:?} with {outcomes:?} and {:?}",
            again.plan, again.needs
        )))
    }

    fn judge_all(&mut self, store: &Store) -> Result<Judged> {
        let mut chains = std::mem::take(&mut self.push.chains);
        let judged = self.judge(store, &mut chains, true).and_then(|judged| {
            if judged.is_partial { self.judge(store, &mut chains, false) } else { Ok(judged) }
        });
        self.push.chains = chains;
        judged
    }

    /// Goes through the edits from the oldest on. With `is_quick`, only as many are compared with
    /// what the store has as can be sent now.
    fn judge(&self, store: &Store, chains: &mut Chains, is_quick: bool) -> Result<Judged> {
        let view = store.view();
        let line = &self.push.line;
        let mut judged =
            Judged { plan: Plan { until: Ms::MAX, ..Plan::default() }, ..Judged::default() };
        judged.plan.wake = self.next_look();
        judged.plan.until = judged.plan.wake.unwrap_or(Ms::MAX);
        if line.all().next().is_none() {
            return Ok(judged);
        }
        let judge = self.judge_with(&view)?;
        let mut verdicts: Vec<(&Arc<Intent>, Verdict)> = Vec::new();
        for intent in line.away().filter(|edit| edit.state == IntentState::Uncertain) {
            verdicts.push((intent, judge.uncertain(intent)?));
        }

        let flying = self.flights.values().filter(|f| matches!(f.job, Job::Write(_))).count();
        let free = PARALLEL_WRITES.saturating_sub(flying);
        let mut room = if is_quick { free } else { usize::MAX };
        let mut busy = 0;
        // Tasks with an edit that waits only for a look at other tasks. The rest of their edits
        // waits as well, so that they can share a request.
        let mut looking: BTreeSet<Entity> = BTreeSet::new();
        // All edits of a task are looked at together, because some have to stay together. The
        // value says whether they are looked at closely.
        let mut begun: BTreeMap<Entity, bool> = BTreeMap::new();
        let mut last = None;
        let mut walk = line.walk(self.wall);
        let mut earlier = Earlier::default();
        while let Some((intent, turn)) = walk.next(&view)? {
            let counts = intent.state.is_live() && !line.is_stuck(intent);
            let is_held = counts && earlier.hold(chains, &view, line, &self.family, intent)?;
            let Some(turn) = turn else { continue };
            if busy >= MOST_AT_ONCE && !begun.contains_key(&intent.entity) {
                let last = *last.get_or_insert_with(|| {
                    let all = begun.keys().filter_map(|entity| line.naming(*entity).next_back());
                    all.map(|intent| intent.id).max()
                });
                if last.is_none_or(|last| last < intent.id) {
                    break;
                }
                continue;
            }
            let verdict = match turn {
                Turn::Blocked => Verdict::Wait,
                Turn::NotBefore(at) => {
                    Verdict::Later(self.now + at.as_millisecond() - self.wall.as_millisecond())
                }
                Turn::Ready if is_held => Verdict::Wait,
                Turn::Ready => {
                    let is_close = *begun.entry(intent.entity).or_insert(room > 0);
                    let comes_back = self.waits_for_a_task(intent);
                    match (judge.queued(intent, !is_close)?, comes_back) {
                        (Verdict::Send, _) if self.meets_a_move(&view, chains, intent)? => {
                            Verdict::Wait
                        }
                        (Verdict::Send, Some(until)) => Verdict::Later(until),
                        (Verdict::Send, None) => {
                            let missing = self.unseen_followers(&view, chains, &judge, intent)?;
                            judged.needs.extend(missing.iter().skip(1));
                            let links = self.unknown_links(&view, chains, intent)?;
                            if !missing.is_empty() || !links.is_empty() {
                                looking.insert(intent.entity);
                            }
                            match missing.first() {
                                Some((task, since)) => Verdict::Look(*task, *since),
                                None if links.is_empty() => Verdict::Send,
                                None => {
                                    judged.links.extend(links);
                                    Verdict::Wait
                                }
                            }
                        }
                        (verdict, _) => verdict,
                    }
                }
            };
            if matches!(verdict, Verdict::Send) {
                room = room.saturating_sub(1);
            }
            if matches!(verdict, Verdict::Look(..) | Verdict::Unsure | Verdict::Send)
                && !judge.is_slow(&verdict)?
            {
                busy += 1;
            }
            verdicts.push((intent, verdict));
        }

        let mut ready: Vec<&Arc<Intent>> = Vec::new();
        let is_ready: BTreeSet<EditId> = verdicts
            .iter()
            .filter(|(_, verdict)| matches!(verdict, Verdict::Send | Verdict::Do(_)))
            .map(|(intent, _)| intent.id)
            .collect();
        let mut is_unsure = false;
        for (intent, verdict) in verdicts {
            match verdict {
                Verdict::Wait => {}
                Verdict::Unsure => is_unsure = true,
                Verdict::Look(subject, since) => {
                    judged.needs.push((subject, since));
                    if let (Edit::DeleteFolder(_), Subject::Folder(folder)) =
                        (&intent.edit, subject)
                    {
                        judged.needs.extend(judge.asked_with(folder, since)?);
                    }
                }
                Verdict::Later(at) => {
                    judged.plan.wake = Some(judged.plan.wake.map_or(at, |wake| wake.min(at)));
                }
                Verdict::Send if looking.contains(&intent.entity) => {}
                Verdict::Send => {
                    if !loses_its_place(line, intent, &is_ready) {
                        ready.push(intent);
                    }
                }
                Verdict::Do(outcome) => judged.outcomes.push((intent.clone(), outcome)),
            }
        }
        judged.plan.groups = self.groups(&ready, free);
        judged.plan.until = judge.until.get().min(judged.plan.wake.unwrap_or(Ms::MAX));
        judged.is_partial =
            is_unsure && is_quick && judged.outcomes.is_empty() && judged.plan.groups.len() < free;
        Ok(judged)
    }

    /// Whether an edit can move a task of which nobody knows yet what the last move did to it. Then
    /// it has to wait, or else nobody can tell what came of which.
    fn meets_a_move(&self, view: &View<'_>, chains: &mut Chains, intent: &Intent) -> Result<bool> {
        let open = self.push.notes.moves.iter().filter(|open| open.by != intent.id);
        let moving: BTreeSet<TaskId> =
            open.flat_map(|open| open.before.iter().map(|(task, _)| *task)).collect();
        if moving.is_empty() {
            return Ok(false);
        }
        let moved = chains.followers(view, &self.push.line, &self.family, intent)?;
        Ok(!moved.is_disjoint(&moving))
    }

    /// Until when an edit that can move other tasks waits for one that is about to come back. Wrike
    /// can bring its links back with it, and nothing names those before. If that takes long, something
    /// is wrong with that task, which must not hold up the others.
    fn waits_for_a_task(&self, intent: &Intent) -> Option<Ms> {
        let line = &self.push.line;
        let until = line.restoring().map(|restore| line.since(restore.id) + MINUTE);
        until.max().filter(|until| *until > self.now && can_move_others(&intent.edit))
    }

    /// What has to be read before an edit may move other tasks. Afterward, only a look from right
    /// before tells what Wrike moved from what somebody else had changed until then.
    fn unseen_followers(
        &self,
        view: &View<'_>,
        chains: &mut Chains,
        judge: &Judge<'_>,
        intent: &Intent,
    ) -> Result<Vec<(Subject, Ms)>> {
        let since = self.push.line.since(intent.id).max(self.now - FRESH);
        let mut missing = Vec::new();
        for task in chains.followers(view, &self.push.line, &self.family, intent)? {
            if judge.just_read(Subject::Task(task), since).is_none()
                && self.is_readable(view, task)?
            {
                missing.push((Subject::Task(task), since));
            }
        }
        Ok(missing)
    }

    /// The links that have to be read before an edit may move other tasks. A colleague can have
    /// made them just now, and Wrike moves the tasks behind them as well.
    fn unknown_links(
        &self,
        view: &View<'_>,
        chains: &mut Chains,
        intent: &Intent,
    ) -> Result<BTreeSet<Id>> {
        if self.push.unknown_links.is_empty() {
            return Ok(BTreeSet::new());
        }
        let mut moved = chains.followers(view, &self.push.line, &self.family, intent)?;
        if let Edit::SetSchedule(task, _) = intent.edit {
            moved.insert(task);
        }
        if can_move_others(&intent.edit) {
            moved.extend(&self.push.restored);
        }
        let links = moved.iter().filter_map(|task| self.push.unknown_links.get(task)).flatten();
        Ok(links.filter(|link| !self.reads.is_bad(link)).cloned().collect())
    }

    /// Whether an answer about a task is to be expected. One that cannot be read must not hold up
    /// the others.
    pub(crate) fn is_readable(&self, view: &View<'_>, task: TaskId) -> Result<bool> {
        let remote = self.push.line.remote(view, Entity::Task(task))?;
        Ok(!self.reads.suspects.contains_key(&task)
            && !remote.is_some_and(|id| self.reads.is_bad(&id)))
    }

    pub(crate) fn judge_with<'a>(&'a self, view: &'a View<'a>) -> Result<Judge<'a>> {
        let me = match view.catalog()?.me {
            Some(me) => view.remote_contact(me)?,
            None => None,
        };
        Ok(Judge {
            now: self.now,
            wall: self.wall,
            view,
            push: &self.push,
            reads: &self.reads,
            troubles: &self.troubles,
            refusals: &self.folders.refusals,
            failed_searches: &self.folders.failures,
            me,
            until: Cell::new(Ms::MAX),
        })
    }

    /// Whether a folder is being changed. An edit that a list has already confirmed can still be on
    /// its way, and then nobody knows any more what it was.
    fn is_changing_folders(&self) -> bool {
        let is_folder = |id: &EditId| {
            let edit = self.push.line.get(*id);
            edit.is_none_or(|edit| matches!(edit.entity, Entity::Folder(_)))
        };
        self.flights.values().any(|flight| match &flight.job {
            Job::Write(edits) => edits.iter().any(is_folder),
            _ => false,
        })
    }

    /// Puts edits of one task into one request, and lets only one request at a time name a task.
    /// Wrike wants changes of folders one after the other.
    fn groups(&self, ready: &[&Arc<Intent>], free: usize) -> Vec<Vec<EditId>> {
        let mut is_changing_folders = self.is_changing_folders();
        let mut taken: BTreeSet<Entity> = BTreeSet::new();
        let mut grouped = BTreeSet::new();
        let mut groups = Vec::new();
        for first in ready {
            if groups.len() >= free {
                break;
            }
            if grouped.contains(&first.id) {
                continue;
            }
            let fits = |other: &&&Arc<Intent>| {
                let is_alone = |intent: &Intent| self.push.alone.contains(&intent.id);
                let both_move = moves_task(&first.edit) && moves_task(&other.edit);
                other.id == first.id
                    || (other.entity == first.entity
                        && shares_request(&first.edit)
                        && shares_request(&other.edit)
                        && (both_move || !is_alone(first) && !is_alone(other)))
            };
            let group: Vec<_> = ready.iter().filter(fits).collect();
            let entities: BTreeSet<Entity> =
                group.iter().flat_map(|intent| holds(intent)).collect();
            grouped.extend(group.iter().map(|intent| intent.id));
            let is_folder = matches!(first.entity, Entity::Folder(_));
            if entities.is_disjoint(&taken) && !(is_folder && is_changing_folders) {
                is_changing_folders |= is_folder;
                groups.push(group.iter().map(|intent| intent.id).collect());
            }
            // Also if the group has to wait: then what comes after it waits as well.
            taken.extend(entities);
        }
        groups
    }
}

/// Whether a task could be in no folder for a while if this edit left now. `is_ready` has the edits
/// that can leave with it.
fn loses_its_place(line: &Line, intent: &Intent, is_ready: &BTreeSet<EditId>) -> bool {
    if !moves_task(&intent.edit) {
        return false;
    }
    let adds = |edit: &Edit| matches!(edit, Edit::AddFolder(..) | Edit::AddParent(..));
    let moves = || {
        line.naming(intent.entity)
            .filter(|other| other.entity == intent.entity && moves_task(&other.edit))
    };
    let is_same = |other: &Intent| other.action == intent.action;
    let gets_one =
        moves().any(|other| is_same(other) && adds(&other.edit) && is_ready.contains(&other.id));
    moves().filter(|other| !is_ready.contains(&other.id)).any(|other| {
        if adds(&other.edit) && (is_same(other) || !adds(&intent.edit) && !gets_one) {
            // Also if the user has to decide about it first.
            return true;
        }
        other.state.is_live() && (is_same(other) || !line.is_stuck(other))
    })
}
