//! A record of what everybody did, to compare with what Wrike has in the end.
//!
//! It only knows what the user did and saw, and the log of the simulator. How the engine works is
//! none of its business.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use api::request::Dates;
use api::wire::{DatesType, TaskDates};
use api::{Id, Request};
use jiff::Timestamp;
use markup::Document;
use model::{AttentionItem, Edit, EditId, Problem, Resolution, Schedule, Task, TaskId};
use sim::{Call, Effect, Entity, What};
use store::{Intent, IntentState};

use crate::common::{Run, schedule, whole};
use crate::scenario::Scenario;

/// Between the last look and the write there is always a short time.
const GAP: i64 = 15;
/// How close Wrike's own changes are to the move that causes them.
const TOGETHER: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Title,
    Description,
    Dates,
}

const FIELDS: [Field; 3] = [Field::Title, Field::Description, Field::Dates];

/// The number of an action of the user. A later one has a higher number.
type Action = usize;

#[derive(Default)]
pub struct Record {
    actions: Action,
    /// When each action was, by Wrike's clock.
    times: Vec<Timestamp>,
    /// Links that are made again with their task, unlike those that the user draws.
    returning: BTreeSet<EditId>,
    /// Those that the user wants after a question, and whether it said that a task moves.
    agreed: BTreeMap<EditId, bool>,
    /// Edits by the action that made them. Those that the engine made are missing.
    made: BTreeMap<EditId, Action>,
    /// When the user answered a question about an edit, knowing what Wrike has instead.
    decided: BTreeMap<EditId, Action>,
    /// Dates that a question about deleting the task has shown.
    told: BTreeSet<(TaskId, String)>,
    /// When the user answered a question about an older edit that this one has replaced, or brought
    /// this one back with an undo. They know what they have seen until then, but that makes this
    /// edit no newer.
    informed: BTreeMap<EditId, Action>,
    /// Edits that a later one had replaced before the current action.
    replaced: BTreeSet<EditId>,
    /// What was on the screen, and at which action for the first time.
    seen: BTreeMap<(TaskId, Field, String), Action>,
}

/// What the user has said about a link that is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    Drawn,
    /// It comes back, and there was a question about it.
    Agreed {
        moves: bool,
    },
    /// It comes back, and nobody was asked.
    Silent,
}

impl Field {
    fn name(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Description => "description",
            Self::Dates => "dates",
        }
    }

    /// The value of an edit in a form in which equal values are equal texts.
    fn wanted(self, edit: &Edit) -> Option<(TaskId, String)> {
        Some(match (self, edit) {
            (Self::Title, Edit::SetTitle(task, text)) => (*task, text.trim().to_owned()),
            (Self::Description, Edit::SetDescription(task, text)) => (*task, markup(text)),
            (Self::Dates, Edit::SetSchedule(task, dates)) => (*task, days(dates)),
            _ => return None,
        })
    }

    /// The same for a value in the log.
    fn logged(self, value: &serde_json::Value) -> String {
        match self {
            Self::Title => value.as_str().unwrap_or_default().trim().to_owned(),
            Self::Description => markup(value.as_str().unwrap_or_default()),
            Self::Dates => {
                let dates: TaskDates = serde_json::from_value(value.clone()).unwrap_or_default();
                days(&schedule(&dates))
            }
        }
    }

    /// The same for what a request asks for.
    fn asked(self, request: &Request) -> Option<String> {
        let Request::UpdateTask { change, .. } = request else { return None };
        match self {
            Self::Title => change.title.as_ref().map(|text| text.trim().to_owned()),
            Self::Description => change.description.as_deref().map(markup),
            Self::Dates => change.dates.as_ref().map(|dates| days(&told(dates))),
        }
    }
}

/// Every task that the user can see, also those in no space.
pub fn every_task(run: &Run) -> Vec<Task> {
    let view = run.view();
    let mut missing = 0;
    let known = (1..).map(|id| view.task(TaskId(id)).unwrap()).take_while(|task| {
        missing = if task.is_some() { 0 } else { missing + 1 };
        missing < 100
    });
    known.flatten().collect()
}

fn markup(text: &str) -> String {
    format!("{:?}", Document::parse(text))
}

/// Wrike works out durations itself, so they do not count.
fn days(schedule: &Schedule) -> String {
    match &whole(*schedule) {
        Schedule::Planned { start, due, work_on_weekends, .. } => {
            format!("{start} to {due}{}", if *work_on_weekends { " with weekends" } else { "" })
        }
        Schedule::Milestone { due } => format!("on {due}"),
        Schedule::Backlog { duration } => format!("{} minutes", duration.unwrap_or(0)),
    }
}

/// Whether a question shows these dates with this text.
fn reads_like(schedule: &Schedule, text: &str) -> bool {
    let Schedule::Planned { start, due, .. } = whole(*schedule) else { return false };
    let mut days = [start, due].map(|day| day.strftime("%b %-d, %Y").to_string()).to_vec();
    days.dedup();
    days.join(" – ") == text
}

fn told(dates: &Dates) -> Schedule {
    let json = serde_json::to_value(dates).unwrap();
    let told: TaskDates = serde_json::from_value(json).unwrap();
    let kind = told.kind.clone().unwrap_or(match (told.start, told.due) {
        (Some(_), Some(_)) => DatesType::Planned,
        _ => DatesType::Backlog,
    });
    schedule(&TaskDates { kind: Some(kind), ..told })
}

/// One change of a field in the log.
struct Turn<'a> {
    effect: &'a Effect,
    from: String,
    to: String,
}

impl Record {
    /// Call it before an action of the user.
    pub fn look(&mut self, run: &Run) {
        self.actions += 1;
        self.times.push(run.sim.now());
        let edits = run.edits();
        self.returning.extend(edits.iter().filter(|edit| edit.comes_back).map(|edit| edit.id));
        let replaced = edits.iter().filter(|edit| edit.state == IntentState::Replaced);
        self.replaced = replaced.map(|edit| edit.id).collect();
        let view = run.view();
        for shown in every_task(run) {
            let task = shown.id;
            let detail = view.detail(task).unwrap();
            let text = detail.map(|detail| markup(&detail.description));
            for (field, value) in [
                (Field::Title, Some(shown.title.trim().to_owned())),
                (Field::Description, text),
                (Field::Dates, Some(days(&shown.schedule))),
            ] {
                if let Some(value) = value {
                    self.seen.entry((task, field, value)).or_insert(self.actions);
                }
            }
        }
    }

    /// Call it after an action, with how many edits there were before.
    pub fn note(&mut self, before: usize, run: &Run) {
        let edits = run.edits();
        for id in before + 1..=edits.len() {
            self.made.insert(EditId(id as i64), self.actions);
        }
        // Undo takes away the edit that had replaced it.
        for edit in edits.iter().filter(|edit| self.replaced.contains(&edit.id)) {
            if edit.state != IntentState::Replaced {
                self.informed.insert(edit.id, self.actions);
            }
        }
    }

    /// The user has read what Wrike has, and wants the edit anyway or not.
    pub fn decide(&mut self, edit: &AttentionItem, how: Resolution, run: &Run) {
        self.decided.insert(edit.id, self.actions);
        if let (Problem::Rejected { message }, Resolution::UseMine) = (&edit.problem, how) {
            *self.agreed.entry(edit.id).or_default() |= message.contains("would move");
        }
        let Some(task) = edit.task else { return };
        let view = run.view();
        let id = view.remote_id(store::Entity::Task(task)).unwrap();
        // This is what the question shows.
        if let Some(there) = view.server_task(task).unwrap() {
            for (field, value) in [
                (Field::Title, there.title.trim().to_owned()),
                (Field::Dates, days(&there.schedule)),
            ] {
                self.seen.entry((task, field, value)).or_insert(self.actions);
            }
        }
        if let (Problem::Conflict { theirs, .. }, Some(id)) = (&edit.problem, id) {
            // The store does not tell the whole text, so look for the one that reads like it.
            for told in run.sim.log().values(&id, "description") {
                let text = told.as_str().unwrap_or_default();
                if Document::parse(text).plain_text().trim() == theirs.trim() {
                    let key = (task, Field::Description, markup(text));
                    self.seen.entry(key).or_insert(self.actions);
                }
            }
            // The title and the dates of a task that is gone by now are only in the question.
            if matches!(edit.edit, Edit::SetTitle(..)) {
                let key = (task, Field::Title, theirs.trim().to_owned());
                self.seen.entry(key).or_insert(self.actions);
            }
            for told in run.sim.log().values(&id, "dates") {
                let there = schedule(&serde_json::from_value(told.clone()).unwrap_or_default());
                if reads_like(&there, theirs) {
                    self.seen.entry((task, Field::Dates, days(&there))).or_insert(self.actions);
                    if matches!(edit.edit, Edit::DeleteTask(_)) {
                        self.told.insert((task, days(&there)));
                    }
                }
            }
        }
    }

    /// When the user last answered a question about an edit.
    pub fn asked_at(&self, edit: EditId) -> Option<Timestamp> {
        self.decided.get(&edit).map(|action| self.times[action - 1])
    }

    /// What the user has said about a link that an edit makes.
    pub fn wish(&self, edit: EditId) -> Wish {
        match self.agreed.get(&edit) {
            _ if !self.returning.contains(&edit) => Wish::Drawn,
            Some(moves) => Wish::Agreed { moves: *moves },
            None => Wish::Silent,
        }
    }

    /// When the user made an edit, unless the engine did.
    pub fn made_at(&self, edit: EditId) -> Option<Timestamp> {
        self.made.get(&edit).map(|action| self.times[action - 1])
    }

    /// Whether a task was on the screen when the user made an edit, or before.
    pub fn had_seen(&self, task: TaskId, edit: EditId) -> bool {
        let made = self.made.get(&edit).copied().unwrap_or(0);
        self.seen.iter().any(|((seen, ..), at)| *seen == task && *at <= made)
    }

    /// Call it after the answer. If a later edit takes the place of the one that the user wants, the
    /// user has seen what that one replaces.
    pub fn decided(&mut self, id: EditId, run: &Run) {
        let edits = run.edits();
        let Some(edit) = edits.iter().find(|edit| edit.id == id) else { return };
        let later = edits.iter().rfind(|other| {
            other.state.is_live() && (other.entity, other.slot) == (edit.entity, edit.slot)
        });
        if let Some(later) = later.filter(|_| edit.state == IntentState::Replaced) {
            self.informed.insert(later.id, self.actions);
        }
    }

    /// When the user last had a say in this edit. What the engine repeats belongs to the action
    /// that asked for it.
    fn action_of(&self, edit: &Intent, edits: &[Intent]) -> Action {
        let made = self.made.get(&edit.id).copied().unwrap_or_else(|| {
            let same = edits.iter().filter(|other| other.id < edit.id && other.edit == edit.edit);
            same.filter_map(|other| self.made.get(&other.id)).copied().max().unwrap_or(0)
        });
        made.max(self.decided.get(&edit.id).copied().unwrap_or(0))
    }
}

impl Scenario {
    fn known(&self) -> &Record {
        self.record.as_ref().unwrap()
    }

    pub fn check_record(&self) {
        let edits = self.run.edits();
        let world = self.run.sim.world();
        for task in world.tasks() {
            let Some(lid) = self.run.view().task_by_remote(&task.id).unwrap() else { continue };
            let is_live = task.scope.as_ref().is_some_and(|scope| !scope.is_deleted());
            for field in FIELDS {
                let turns = self.turns(&task.id, field);
                self.check_nothing_replaced(lid, field, &turns, &edits);
                if is_live {
                    self.check_last_word(lid, field, &turns, &edits);
                }
            }
        }
    }

    fn turns(&self, id: &Id, field: Field) -> Vec<Turn<'_>> {
        let effects = self.run.sim.log().effects().iter();
        let own = effects.filter(|effect| effect.entity == Entity::Task && effect.id == *id);
        own.flat_map(|effect| {
            let changes = effect.changes.iter().filter(|change| change.field == field.name());
            changes.map(move |change| Turn {
                effect,
                from: field.logged(&change.from),
                to: field.logged(&change.to),
            })
        })
        .filter(|turn| turn.from != turn.to || turn.effect.what == What::Created)
        .collect()
    }

    /// What a request of the client asked for.
    pub fn request(&self, no: u64) -> Option<&Request> {
        self.run.sim.log().entries().iter().find_map(|entry| match &entry.call {
            Call::Client(request) if entry.no == no => Some(request),
            _ => None,
        })
    }

    /// When a request of the client left.
    pub fn left(&self, no: u64) -> Option<Timestamp> {
        let log = self.run.sim.log().entries();
        let mut own = log.iter().filter(|entry| matches!(entry.call, Call::Client(_)));
        own.find(|entry| entry.no == no).map(|entry| entry.at)
    }

    /// What a colleague wrote is only replaced if the user had seen it.
    fn check_nothing_replaced(
        &self,
        task: TaskId,
        field: Field,
        turns: &[Turn<'_>],
        edits: &[Intent],
    ) {
        for (at, turn) in turns.iter().enumerate() {
            if !turn.effect.by_client || turn.effect.what != What::Changed {
                continue;
            }
            let Some(before) = turns[..at].iter().rfind(|other| other.to == turn.from) else {
                continue;
            };
            // Nobody can take a write back that is on its way, however long that takes.
            let left = self.left(turn.effect.no).unwrap_or(turn.effect.at);
            let age = left.as_second() - before.effect.at.as_second();
            if before.effect.by_client || age < GAP {
                continue;
            }
            // The user's own move had already brought it there, or somebody else changed it so soon
            // after such a move that Wrike's times do not tell the two apart.
            let is_as_moved = turns[..at].iter().any(|own| {
                let apart = before.effect.at.as_second() - own.effect.at.as_second();
                own.effect.by_client
                    && own.effect.what == What::Rescheduled
                    && (own.to == turn.from || (0..=TOGETHER).contains(&apart))
            });
            // The same if the user's move left this task where it was.
            let is_overlapping = self.run.sim.log().entries().iter().any(|entry| {
                let apart = before.effect.at.as_second() - entry.at.as_second();
                field == Field::Dates
                    && matches!(&entry.call, Call::Client(request) if field.asked(request).is_some())
                    && (0..=TOGETHER).contains(&apart)
            });
            if is_as_moved || is_overlapping {
                continue;
            }
            let asked = self.request(turn.effect.no).and_then(|request| field.asked(request));
            let seen = self.known().seen.get(&(task, field, turn.from.clone())).copied();
            // The user also knows what they have entered themselves and then replaced.
            let own = edits
                .iter()
                .filter(|edit| field.wanted(&edit.edit) == Some((task, turn.from.clone())));
            let seen = own.map(|edit| self.known().action_of(edit, edits)).chain(seen).min();
            let is_known = edits.iter().any(|edit| {
                let wanted = field.wanted(&edit.edit);
                wanted.is_some_and(|(on, wanted)| on == task && Some(wanted) == asked)
                    && seen.is_some_and(|seen| {
                        let informed = self.known().informed.get(&edit.id).copied().unwrap_or(0);
                        seen <= informed.max(self.known().action_of(edit, edits))
                    })
            });
            assert!(
                is_known,
                "{field:?} of {task:?}: {:?} of a colleague was replaced by {:?} at {} without \
                 asking{}",
                turn.from,
                turn.to,
                turn.effect.at,
                self.story(task, field, turns, turn.effect.no)
            );
        }
    }

    /// The last edit that counts as done is what Wrike has, unless somebody changed it since.
    fn check_last_word(&self, task: TaskId, field: Field, turns: &[Turn<'_>], edits: &[Intent]) {
        let of_field = |edit: &&Intent| field.wanted(&edit.edit).is_some_and(|(on, _)| on == task);
        let mut own: Vec<&Intent> = edits.iter().filter(of_field).collect();
        // An answer about an old edit counts more than what the user typed before it.
        own.sort_by_key(|edit| (self.known().action_of(edit, edits), edit.id));
        let is_done = |edit: &&Intent| edit.state == IntentState::Acknowledged;
        let Some(at) = own.iter().rposition(is_done) else { return };
        let (last, later) = (own[at], &own[at + 1..]);
        let (_, wanted) = field.wanted(&last.edit).unwrap();
        let asks = |turn: &Turn<'_>| {
            turn.effect.by_client
                && turn.effect.what == What::Changed
                && self.request(turn.effect.no).and_then(|request| field.asked(request)).as_ref()
                    == Some(&wanted)
        };
        let arrived = turns.iter().rposition(|turn| turn.to == wanted || asks(turn));
        let next = match arrived {
            Some(at) => turns.get(at + 1),
            // It was like that from the start.
            None if turns.first().is_none_or(|first| first.from == wanted) => turns.first(),
            None => {
                let entries = self.run.sim.log().entries().iter();
                let mut requests = entries.filter_map(|entry| match (&entry.call, &entry.result) {
                    (Call::Client(request), Ok(())) => field.asked(request),
                    _ => None,
                });
                assert!(
                    requests.any(|asked| asked == wanted),
                    "{field:?} of {task:?}: {wanted:?} counts as done and never arrived"
                );
                return;
            }
        };
        let Some(next) = next.filter(|next| next.effect.by_client) else { return };
        // The user was asked about a later edit, and keeps what Wrike has.
        if later.iter().any(|edit| edit.state == IntentState::Discarded) {
            return;
        }
        // A later one was not needed, because it was like that already in the end.
        let last_value = turns.last().map(|turn| turn.to.as_str());
        let is_last = |edit: &&Intent| {
            edit.state != IntentState::Canceled
                && field.wanted(&edit.edit).is_some_and(|(_, to)| Some(to.as_str()) == last_value)
        };
        if later.iter().any(is_last) {
            return;
        }
        // The same if it was like that after this change, and something else came later.
        let is_overruled = later.iter().any(|edit| {
            edit.state == IntentState::Void
                && field.wanted(&edit.edit).is_some_and(|(_, wanted)| {
                    turns[arrived.map_or(0, |at| at + 1)..].iter().any(|turn| turn.to == wanted)
                })
        });
        if is_overruled {
            return;
        }
        // An edit can arrive although it was taken back when its answer was missing.
        let asked = self.request(next.effect.no).and_then(|request| field.asked(request));
        let is_given_up = later.iter().any(|edit| {
            edit.state == IntentState::Canceled
                && field.wanted(&edit.edit).map(|(_, wanted)| wanted) == asked
        });
        if is_given_up {
            return;
        }
        if self.is_never_shown(next, turns) {
            return;
        }
        // The user wanted to delete the task, was asked because of the new dates, and wants it back.
        let since = arrived.map_or(0, |at| at + 1);
        let told = |turn: &Turn<'_>| self.known().told.contains(&(task, turn.to.clone()));
        if field == Field::Dates && turns[since..].iter().any(told) {
            return;
        }
        let since = self.known().action_of(last, edits);
        // A later move of the user takes it away. What happens after that is no matter, also if
        // the task comes by the same dates once more.
        let sent = turns.iter().rposition(asks).unwrap_or(turns.len());
        let mut left = turns[sent..].iter().filter(|turn| turn.from == wanted).chain([next]);
        let is_expected = left.any(|turn| {
            turn.effect.by_client
                && turn.effect.what == What::Rescheduled
                && self.moved_since(turn.effect.no, since, edits)
        });
        // If it takes a while until all is to be seen that came of a move, and the user moves
        // something else meanwhile, nobody can tell which of the two moved the task.
        let begin = arrived.map(|at| turns[at].effect.at.as_second()).unwrap_or(0);
        let end = next.effect.at.as_second() + self.lag;
        let is_overtaken = self.lag > 0
            && self.run.sim.log().entries().iter().any(|entry| {
                matches!(entry.call, Call::Client(_))
                    && (begin..=end).contains(&entry.at.as_second())
                    && self.moved_since(entry.no, since, edits)
            });
        assert!(
            is_expected || is_overtaken,
            "{field:?} of {task:?}: {wanted:?} became {:?} at {}, and the user does not know{}",
            next.to,
            next.effect.at,
            self.story(task, field, turns, next.effect.no)
        );
    }

    /// Whether a colleague changed the task again before any answer could show what became of it,
    /// also if Wrike moved it once more because of the user in between.
    fn is_never_shown(&self, next: &Turn<'_>, turns: &[Turn<'_>]) -> bool {
        let (id, from) = (&next.effect.id, (next.effect.at, next.effect.no));
        let mut later = turns.iter().skip_while(|turn| (turn.effect.at, turn.effect.no) != from);
        let Some(after) = later.find(|turn| !turn.effect.by_client) else { return false };
        let between = next.effect.at..=after.effect.at;
        !self.run.sim.log().entries().iter().any(|entry| {
            between.contains(&entry.at)
                && entry.result.is_ok()
                && match &entry.call {
                    Call::Client(Request::GetTasks { ids, .. }) => ids.contains(id),
                    Call::Client(Request::ListTasks { .. }) => true,
                    _ => false,
                }
        })
    }

    /// What happened to a field, for the message of a failure.
    fn story(&self, task: TaskId, field: Field, turns: &[Turn<'_>], no: u64) -> String {
        let mut story = String::from("\nWhat happened to it:");
        for turn in turns {
            let Effect { no, by_client, at, what, .. } = turn.effect;
            let who = if *by_client { "we" } else { "a colleague" };
            let _ = write!(story, "\n  {at} {no} {who}: {what:?} {} -> {}", turn.from, turn.to);
        }
        story.push_str("\nLinks:");
        let view = self.run.view();
        let links = self.run.sim.log().effects().iter();
        for effect in links.filter(|effect| effect.entity == Entity::Dependency) {
            let Effect { no, by_client, at, what, changes, .. } = effect;
            let who = if *by_client { "we" } else { "a colleague" };
            let _ = write!(story, "\n  {at} {no} {who}: {what:?}");
            for change in changes {
                let id = change.to.as_str().or(change.from.as_str()).unwrap_or_default();
                let task = view.task_by_remote(&Id::from(id)).unwrap();
                let _ = write!(story, " {} {task:?}", change.field);
            }
        }
        story.push_str("\nEdits:");
        let edits = self.run.edits();
        // Those that others moved it with, or that moved it.
        let actions = |edit: &Intent| self.known().action_of(edit, &edits);
        let own =
            edits.iter().filter(|edit| field.wanted(&edit.edit).is_some_and(|(on, _)| on == task));
        let mut own: Vec<Action> = own.map(actions).collect();
        own.sort_unstable();
        let last = own.iter().rev().nth(3).or(own.first()).copied().unwrap_or(0);
        for edit in edits.iter().filter(|edit| actions(edit) >= last) {
            let of_field = field.wanted(&edit.edit).filter(|(on, _)| *on == task);
            let of_any = Field::Dates.wanted(&edit.edit).filter(|_| field == Field::Dates);
            let is_link = matches!(edit.edit, Edit::AddLink { .. } | Edit::ChangeLink { .. });
            let Some((on, wanted)) = of_field.or(of_any) else {
                if is_link {
                    let _ = write!(story, "\n    {:?} {:?} {:?}", edit.id, edit.edit, edit.state);
                }
                continue;
            };
            let action = actions(edit);
            let _ = write!(
                story,
                "\n  {:?} of action {action} at {}: {on:?} {wanted} {:?}",
                edit.id, edit.created, edit.state
            );
        }
        story.push_str("\nRequests:");
        for entry in self.run.sim.log().entries() {
            if (no.saturating_sub(12)..=no + 1).contains(&entry.no) {
                let (call, fault) = (format!("{:?}", entry.call), &entry.fault);
                let call: String = call.chars().take(300).collect();
                let _ = write!(story, "\n  {} {} {fault:?} {call}", entry.at, entry.no);
            }
        }
        let asked = self.request(no).and_then(|request| field.asked(request));
        let task = match self.request(no) {
            Some(Request::UpdateTask { id, .. }) => self.run.view().task_by_remote(id).unwrap(),
            _ => None,
        };
        let _ = write!(story, "\nThe request {no}: {task:?} {asked:?}");
        story
    }

    /// Whether the user moved something with a request that belongs to a later action than this.
    fn moved_since(&self, no: u64, action: Action, edits: &[Intent]) -> bool {
        let Some(request) = self.request(no) else { return false };
        let view = self.run.view();
        edits.iter().any(|edit| {
            let is_it = match (request, &edit.edit) {
                (Request::UpdateTask { id, .. }, Edit::SetSchedule(task, dates)) => {
                    view.remote_id(store::Entity::Task(*task)).unwrap().as_ref() == Some(id)
                        && Field::Dates.asked(request) == Some(days(dates))
                }
                (Request::CreateDependency { .. }, Edit::AddLink { .. })
                | (Request::UpdateDependency { .. }, Edit::ChangeLink { .. }) => true,
                _ => false,
            };
            is_it && self.known().action_of(edit, edits) > action
        })
    }
}
