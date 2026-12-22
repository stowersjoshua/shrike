//! The user and a colleague change things at random while requests fail at random, Wrike behaves in
//! any way that is not ruled out, and the application crashes. Afterward nothing may be lost, sent
//! twice or different.
//!
//! A run follows from its seed. The normal test run tries a few seeds; for a long simulation set
//! how many: `PROPTEST_CASES=5000 ./dev/run cargo test --release -p sync --test simulation`. To
//! share the work between processes, give each of them a range: `PROPTEST_CASES=1000..2000`.
//! A failure names its seeds. To look at one, add it to a regression test below.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(non_snake_case, clippy::allow_attributes, reason = "the names of capability tests")]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use api::Id;
use common::Run;
use jiff::{SignedDuration, Timestamp};
use model::{
    Edit, FieldKind, FieldValue, Importance, LinkKind, NewTask, Problem, Resolution, Schedule,
    Scope, Side, Task, UndoToken,
};
use sim::{Entity, Fault, Quirks, Rates, Rng, Sim, What};
use store::IntentState;
use sync::{Activity, Input, Options};

/// How many seeds are tried if nobody asks for more.
const CASES: u64 = 24;

/// What the user did, to compare with what Wrike got.
#[derive(Default)]
struct Typed {
    count: usize,
    undo: Vec<UndoToken>,
    /// The title that was on the screen when the user typed this one.
    titles: BTreeMap<String, String>,
    /// Titles that were sent although Wrike had another one, because the user said so.
    insisted: BTreeSet<String>,
    /// Comments that were sent again because the user said so.
    repeated: BTreeSet<String>,
}

struct Scenario {
    run: Run,
    rng: Rng,
    typed: Typed,
}

impl Scenario {
    fn new(seed: u64) -> Self {
        let mut rng = Rng::stream(seed, 1);
        let count = 8 + rng.below(40);
        let sim = Sim::generated(seed, count).with_quirks(Quirks::random(seed));
        let mut options = Options::new(seed);
        options.page_size = [3, 7, 20, 1000][rng.below(4)];
        options.text_page_size = [2, 5, 200][rng.below(3)];
        let mut run = Run::new(sim, options);
        run.clock_ahead = SignedDuration::from_mins([0, 0, 90, -90][rng.below(4)]);
        Self { run, rng, typed: Typed::default() }
    }

    /// Like `play`, but the clock of the computer is wrong now and then.
    fn play_with_jumps(&mut self, most: i64) {
        for _ in 0..4 {
            self.play();
            let minutes = [0, 1, -1, 5, -5, 90, -90, most, -most][self.rng.below(9)];
            self.run.set_clock(SignedDuration::from_mins(minutes));
        }
        self.run.set_clock(SignedDuration::ZERO);
    }

    fn play(&mut self) {
        let trouble = [0.0, 0.02, 0.1, 0.25][self.rng.below(4)];
        self.run.sim.faults().rates(Rates::evenly(trouble));
        let actions = 20 + self.rng.below(60);
        for _ in 0..actions {
            match self.rng.below(100) {
                0..45 => self.edit(),
                45..75 => {
                    // What is refused is no change.
                    let _ = self.run.sim.outside().do_something(&mut self.rng);
                }
                75..79 => self.run.crash(),
                79..83 => self.run.offline = !self.run.offline,
                83..88 => self.look_around(),
                88..92 => self.decide(),
                92..95 => {
                    if let Some(token) = self.typed.undo.pop() {
                        self.run.undo(token);
                    }
                }
                95..97 => {
                    let activity = [Activity::Active, Activity::Idle, Activity::Suspended];
                    self.run.step(Input::Activity(activity[self.rng.below(3)]));
                }
                97 => self.run.step(Input::SyncNow),
                98 => self.run.sim.faults().next(Fault::Unauthorized),
                _ => self.run.step(Input::SignedIn),
            }
            let pause = [0, 1, 3, 20, 90, 400][self.rng.below(6)];
            self.run.pass(pause);
        }
        self.run.step(Input::Activity(Activity::Active));
    }

    fn tasks(&self) -> Vec<Task> {
        let view = self.run.view();
        let mut tasks = BTreeMap::new();
        for space in &view.catalog().unwrap().spaces {
            for task in view.tasks(Scope::Folder(*space)).unwrap().tasks {
                tasks.insert(task.id, task);
            }
        }
        tasks.into_values().collect()
    }

    fn edit(&mut self) {
        let tasks = self.tasks();
        let (Some(task), Some(other)) = (self.rng.pick(&tasks), self.rng.pick(&tasks)) else {
            return;
        };
        let word = {
            self.typed.count += 1;
            format!("User's note {} <&> \"x\"", self.typed.count)
        };
        let edit = self.any_edit(task, other, &word);
        if let Edit::SetTitle(_, title) = &edit {
            self.typed.titles.insert(title.clone(), task.title.clone());
        }
        // An edit that makes no sense is refused at once, and the user knows.
        if let Ok(receipt) = self.run.try_submit(edit) {
            self.typed.undo.push(receipt.undo);
        }
    }

    fn any_edit(&mut self, task: &Task, other: &Task, word: &str) -> Edit {
        let id = task.id;
        let rng = &mut self.rng;
        let view = self.run.view();
        let catalog = view.catalog().unwrap();
        let mut folders: Vec<_> = catalog.folders.keys().copied().collect();
        folders.sort();
        let folder = *rng.pick(&folders).unwrap();
        let mut people: Vec<_> = catalog.contacts.keys().copied().collect();
        people.sort();
        let person = *rng.pick(&people).unwrap();
        let mut statuses: Vec<_> = catalog.statuses.keys().copied().collect();
        statuses.sort();
        let status = *rng.pick(&statuses).unwrap();
        let day = |rng: &mut Rng, hour| {
            jiff::civil::date(2026, 3, 2 + rng.below(20) as i8).at(hour, 0, 0, 0)
        };
        let schedule = |rng: &mut Rng| {
            let (a, b) = (day(rng, 9), day(rng, 17));
            match rng.below(6) {
                0 => Schedule::UNSCHEDULED,
                1 => Schedule::Milestone { due: day(rng, 17) },
                _ => Schedule::Planned {
                    start: a.min(b.date().at(9, 0, 0, 0)),
                    due: b.max(a.date().at(17, 0, 0, 0)),
                    duration: 480,
                    work_on_weekends: rng.chance(0.2),
                },
            }
        };
        let detail = view.detail(id).unwrap();
        let comments = detail.iter().flat_map(|d| &d.comments).collect::<Vec<_>>();
        let links = detail.iter().flat_map(|d| &d.links).map(|(link, _)| link).collect::<Vec<_>>();
        match rng.below(100) {
            0..16 => Edit::SetTitle(id, word.trim().into()),
            16..30 => Edit::SetSchedule(id, schedule(rng)),
            30..36 => Edit::SetStatus(id, status),
            36..38 => Edit::SetImportance(id, [Importance::Low, Importance::High][rng.below(2)]),
            38..44 => Edit::SetDescription(id, format!("It's <b>{}</b> = 1", word.len())),
            44..49 => {
                let mut fields: Vec<_> = catalog
                    .fields
                    .values()
                    .filter(|field| field.kind == FieldKind::Text && !field.read_only)
                    .collect();
                fields.sort_by_key(|field| field.id);
                match rng.pick(&fields) {
                    Some(field) => {
                        Edit::SetField(id, field.id, Some(FieldValue::Text(word.into())))
                    }
                    None => Edit::SetTitle(id, word.into()),
                }
            }
            49..53 if task.assignees.contains(&person) => Edit::RemoveAssignee(id, person),
            49..53 => Edit::AddAssignee(id, person),
            53..56 => Edit::AddFolder(id, folder),
            56..58 => match task.folders.first() {
                Some(folder) => Edit::RemoveFolder(id, *folder),
                None => Edit::AddFolder(id, folder),
            },
            58..60 => Edit::AddParent(id, other.id),
            60..62 => match task.parents.first() {
                Some(parent) => Edit::RemoveParent(id, *parent),
                None => Edit::AddParent(id, other.id),
            },
            62..65 => Edit::MoveNextTo {
                task: id,
                anchor: other.id,
                side: [Side::Above, Side::Below][rng.below(2)],
            },
            65..70 => Edit::AddLink {
                predecessor: id,
                successor: other.id,
                kind: [LinkKind::FinishToStart, LinkKind::StartToStart][rng.below(2)],
                lag: rng.below(2) as i64 * 480,
            },
            70..73 => match rng.pick(&links) {
                Some(link) if rng.chance(0.5) => Edit::RemoveLink(link.id),
                Some(link) => Edit::ChangeLink { link: link.id, kind: link.kind, lag: 960 },
                None => Edit::SetTitle(id, word.into()),
            },
            73..80 => {
                let reply_to = rng.pick(&comments).filter(|_| rng.chance(0.4));
                Edit::AddComment {
                    task: id,
                    markup: format!("Comment {}", self.typed.count),
                    reply_to: reply_to.map(|comment| comment.reply_to.unwrap_or(comment.id)),
                }
            }
            80..82 => match rng.pick(&comments) {
                Some(comment) if rng.chance(0.5) => Edit::DeleteComment(comment.id),
                Some(comment) => {
                    Edit::ChangeComment { comment: comment.id, markup: format!("New {word}") }
                }
                None => Edit::SetTitle(id, word.into()),
            },
            82..85 => Edit::AddAttachment { task: id, path: format!("/tmp/{word}.txt").into() },
            85..88 => Edit::DeleteTask(id),
            _ => {
                let new = NewTask {
                    title: format!("Task {}", self.typed.count),
                    folder: rng.chance(0.8).then_some(folder),
                    parent: rng.chance(0.4).then_some(id),
                    status: None,
                    schedule: schedule(rng),
                    assignees: vec![],
                    importance: Importance::Normal,
                    description: "It's new".into(),
                    // Not drawn, so that the seeds of the regression tests keep their meaning.
                    place: match self.typed.count % 4 {
                        0 => Some((other.id, Side::Above)),
                        1 => Some((other.id, Side::Below)),
                        _ => None,
                    },
                };
                Edit::CreateTask(new)
            }
        }
    }

    fn look_around(&mut self) {
        let tasks = self.tasks();
        let mut folders: Vec<_> =
            self.run.view().catalog().unwrap().folders.keys().copied().collect();
        folders.sort();
        let folder = self.rng.pick(&folders).copied().map(Scope::Folder);
        let scope = if self.rng.chance(0.8) { folder } else { Some(Scope::MyWork) };
        let task = self.rng.pick(&tasks).map(|task| task.id).filter(|_| self.rng.chance(0.7));
        self.run.step(Input::Viewing { scope, task });
    }

    /// Answers one of the questions that wait for the user.
    fn decide(&mut self) {
        let waiting = self.run.attention();
        let Some(item) = self.rng.pick(&waiting) else { return };
        let mine = self.rng.chance(0.6);
        if mine {
            match &item.edit {
                Edit::SetTitle(_, title) => _ = self.typed.insisted.insert(title.clone()),
                Edit::AddComment { markup, .. } if item.problem == Problem::MaybeSent => {
                    self.typed.repeated.insert(markup.clone());
                }
                _ => {}
            }
        }
        let how = if mine { Resolution::UseMine } else { Resolution::Discard };
        self.run.resolve(item.id, how);
    }

    /// Lets everything come to rest, with an answer to every question.
    fn settle(&mut self) {
        self.run.settle();
        for _ in 0..3 {
            if self.run.attention().is_empty() {
                return;
            }
            self.decide();
            self.run.settle();
        }
        while let Some(item) = self.run.attention().first() {
            self.run.resolve(item.id, Resolution::Discard);
        }
        self.run.settle();
    }

    /// Lets everything come to rest without a user who asks for a full check or signs in again
    /// although nobody asked them to.
    fn settle_quietly(&mut self) {
        self.run.offline = false;
        self.run.sim.faults().stop();
        if self.run.status().phase == model::SyncPhase::NeedsSignIn {
            self.run.step(Input::SignedIn);
        }
        for _ in 0..4 {
            self.run.pass(3 * 3600);
            if self.run.status().phase == model::SyncPhase::NeedsSignIn {
                self.run.step(Input::SignedIn);
            }
            while let Some(item) = self.run.attention().first() {
                self.run.resolve(item.id, Resolution::Discard);
            }
        }
        self.run.pass(3 * 3600);
    }

    fn check(&mut self) {
        self.run.check();
        self.run.check_budget();
        self.check_created();
        self.check_confirmed();
        self.check_overwritten();
    }

    /// Whether the user saw a title before typing another one, perhaps with some in between.
    fn had_seen(&self, typed: &str, title: &str) -> bool {
        let mut at = typed;
        while !self.typed.insisted.contains(at) {
            match self.typed.titles.get(at) {
                Some(seen) if seen == title => return true,
                Some(seen) => at = seen,
                // Not a title of the user, or one that was undone.
                None => return at == typed,
            }
        }
        true
    }

    /// Nothing that the user made ever exists twice, and nothing that counts as sent is missing.
    fn check_created(&self) {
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
                Entity::Task => "title",
                Entity::Comment => "text",
                Entity::Attachment => "name",
                Entity::Dependency | Entity::Folder | Entity::Timelog => continue,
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

/// Like the test above, but nobody presses "Sync now" at the end.
#[test]
#[ignore = "takes minutes"]
fn review_converges_without_help() {
    converges(100_000, Scenario::play);
}

#[test]
#[ignore = "takes minutes"]
fn review_converges_although_the_clock_jumps() {
    converges(200_000, |scenario| scenario.play_with_jumps(2000));
}

/// The same with an error of the clock that is shorter than the time to come to rest.
#[test]
#[ignore = "takes minutes"]
fn review_converges_although_the_clock_jumps_a_little() {
    converges(200_000, |scenario| scenario.play_with_jumps(120));
}

/// The seeds to try, by default this many.
fn wanted(count: u64) -> std::ops::Range<u64> {
    let Ok(text) = std::env::var("PROPTEST_CASES") else { return 0..count };
    match text.split_once("..") {
        Some((from, to)) => from.parse().unwrap()..to.parse().unwrap(),
        None => 0..text.parse().unwrap(),
    }
}

fn converges(from: u64, play: fn(&mut Scenario)) {
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let seeds = wanted(200);
    let (from, count) = (from + seeds.start, (seeds.end - seeds.start) as usize);
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                loop {
                    let seed = from + next.fetch_add(1, Ordering::Relaxed) as u64;
                    if seed >= from + count as u64 {
                        break;
                    }
                    let run = || {
                        let mut scenario = Scenario::new(seed);
                        play(&mut scenario);
                        scenario.settle_quietly();
                        let differences = scenario.run.differences();
                        if differences.is_empty() {
                            scenario.check();
                        }
                        differences
                    };
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
                        Ok(differences) if differences.is_empty() => {}
                        Ok(differences) => {
                            failed
                                .lock()
                                .unwrap()
                                .push(format!("{seed}: {}", differences.join("\n")));
                        }
                        Err(_) => failed.lock().unwrap().push(format!("{seed}: panic")),
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "{} of {count}:\n{}", failed.len(), failed.join("\n"));
}

fn simulate(seed: u64) {
    let mut scenario = Scenario::new(seed);
    scenario.play();
    scenario.settle();
    scenario.check();
}

/// Runs seeds on several threads and names all that failed.
#[expect(clippy::print_stdout, reason = "belongs to the panic above it")]
fn simulate_all(seeds: &[u64]) {
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let work = || {
        while let Some(seed) = seeds.get(next.fetch_add(1, Ordering::Relaxed)) {
            // The panic itself is printed as usual.
            if std::panic::catch_unwind(|| simulate(*seed)).is_err() {
                println!("The last panic of this thread belongs to seed {seed}");
                failed.lock().unwrap().push(*seed);
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(6));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(work);
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(failed.is_empty(), "failed seeds: {failed:?}");
}

#[test]
fn cap_offline_edits__converges_under_random_faults() {
    simulate_all(&wanted(CASES).collect::<Vec<_>>());
}

// Seeds that failed once. What they found also has a test of its own in another file,
// because a seed can lead somewhere else after the engine or the simulator changes.

#[test]
fn regression_a_create_is_always_settled() {
    simulate_all(&[50336, 51685]);
}

/// Here the new task was erased before the application knew that it had arrived.
#[test]
fn regression_a_create_is_repeated_only_if_nothing_is_left_of_it() {
    simulate_all(&[5080]);
}

#[test]
fn regression_no_subtask_keeps_a_parent_that_is_gone() {
    simulate_all(&[20132, 20420, 31189, 31209, 50112, 50888, 50918, 52122]);
}

#[test]
fn regression_a_late_refusal_does_not_stop_everything() {
    simulate_all(&[1085, 1197]);
}

#[test]
fn the_same_seed_gives_the_same_run() {
    let record = |seed| {
        let mut scenario = Scenario::new(seed);
        scenario.play();
        scenario.settle();
        // Every store makes up a name for its marks.
        let mark = scenario.run.edits().first().map(|intent| intent.mark.clone()).unwrap();
        let device = mark.split('-').next().unwrap().to_owned();
        let sent = scenario.run.sent.iter();
        sent.map(|sent| format!("{sent:?}").replace(&device, "device")).collect::<Vec<_>>()
    };
    for seed in [7, 8] {
        let (first, second) = (record(seed), record(seed));
        let difference = first.iter().zip(&second).find(|(a, b)| a != b);
        assert!(difference.is_none(), "{difference:#?}");
        assert_eq!(first.len(), second.len());
    }
}

/// Seed 200094 of the test above: a clock that jumps forward makes a task twice.
#[test]
fn review_no_task_is_made_twice_although_the_clock_jumps() {
    let mut scenario = Scenario::new(200_094);
    scenario.play_with_jumps(120);
    scenario.settle_quietly();
    for effect in scenario.run.sim.log().effects() {
        if effect.what == What::Created && effect.by_client && effect.entity == Entity::Task {
            println!("{} {:?} {:?}", effect.at, effect.id, effect.changes.first());
        }
    }
    for sent in scenario.run.sent.iter().filter(|sent| common::is_create(&sent.request)) {
        println!("{} life {} {:.140?}", sent.at, sent.life, sent.request);
    }
    for (at, ahead) in &scenario.run.clock {
        println!("{at} the clock is ahead by {ahead:?}");
    }
    scenario.check_created();
}
