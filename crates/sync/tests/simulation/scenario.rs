//! What the user and a colleague do, and how it comes to rest.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use jiff::SignedDuration;
use model::{
    AttentionItem, Edit, FieldKind, FieldValue, Importance, LinkKind, NewTask, Problem, Resolution,
    Schedule, Scope, Side, Task, UndoToken,
};
use sim::{Fault, Quirks, Rates, Rng, Sim};
use sync::{Activity, Input, Options};

use crate::common::Run;
use crate::deletions::Deletions;
use crate::record::{Record, every_task};
use crate::trouble::AllBroken;

/// What the user did, to compare with what Wrike got.
#[derive(Default)]
pub struct Typed {
    pub count: usize,
    pub undo: Vec<UndoToken>,
    /// The title that was on the screen when the user typed this one.
    pub titles: BTreeMap<String, String>,
    /// Titles that were sent although Wrike had another one, because the user said so.
    pub insisted: BTreeSet<String>,
    /// New things that were sent again because the user said so.
    pub repeated: BTreeSet<String>,
}

pub struct Scenario {
    pub run: Run,
    pub rng: Rng,
    pub typed: Typed,
    /// What fails whenever it is asked for.
    pub broken: AllBroken,
    /// How many seconds it takes at most until reads show all that came of a write.
    pub lag: i64,
    /// The same for lists.
    pub list_lag: i64,
    /// Decides what is done with folders, if anything.
    pub folder_rng: Option<Rng>,
    /// The deletions that the user may undo, if linked tasks are deleted.
    pub deletions: Option<Deletions>,
    /// Actions of the user that were undone, each with the action that did it.
    pub undone: BTreeMap<i64, i64>,
    /// Only kept where linked tasks are moved.
    pub record: Option<Record>,
}

impl Scenario {
    /// Reads by id are always up to date. The seeds that failed once are from that time.
    pub fn gentle(seed: u64) -> Self {
        Self::new(seed, Quirks { read_delay: Duration::ZERO, ..Quirks::random(seed) })
    }

    pub fn new(seed: u64, quirks: Quirks) -> Self {
        Self::with(seed, quirks, Sim::generated)
    }

    /// `generate` makes a world from a seed and a number of tasks.
    pub fn with(seed: u64, quirks: Quirks, generate: fn(u64, usize) -> Sim) -> Self {
        let mut rng = Rng::stream(seed, 1);
        let lag = (quirks.read_delay + quirks.cascade_delay).as_secs() as i64;
        let list_lag = (quirks.read_delay + quirks.list_delay).as_secs() as i64;
        let count = 8 + rng.below(40);
        let sim = generate(seed, count).with_quirks(quirks);
        let mut options = Options::new(seed);
        options.page_size = [3, 7, 20, 1000][rng.below(4)];
        options.text_page_size = [2, 5, 200][rng.below(3)];
        let mut run = Run::new(sim, options);
        run.clock_ahead = SignedDuration::from_mins([0, 0, 90, -90][rng.below(4)]);
        Self {
            run,
            rng,
            typed: Typed::default(),
            broken: AllBroken::default(),
            lag,
            list_lag,
            folder_rng: None,
            deletions: None,
            undone: BTreeMap::new(),
            record: None,
        }
    }

    /// Like `play`, but the clock of the computer is wrong now and then.
    pub fn play_with_jumps(&mut self, most: i64) {
        for _ in 0..4 {
            self.play();
            let minutes = [0, 1, -1, 5, -5, 90, -90, most, -most][self.rng.below(9)];
            self.run.set_clock(SignedDuration::from_mins(minutes));
        }
        self.run.set_clock(SignedDuration::ZERO);
    }

    pub fn play(&mut self) {
        let trouble = [0.0, 0.02, 0.1, 0.25][self.rng.below(4)];
        self.run.sim.faults().rates(Rates::evenly(trouble));
        let actions = 20 + self.rng.below(60);
        for _ in 0..actions {
            self.act();
        }
        self.run.step(Input::Activity(Activity::Active));
    }

    /// One thing that somebody does, and some time.
    pub fn act(&mut self) {
        self.act_on_folders();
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
                self.undo();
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

    /// Does something as the user, and takes it down if there is a record.
    pub fn as_user<T>(&mut self, act: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.record.is_some().then(|| self.run.edits().len());
        if let Some(record) = &mut self.record {
            record.look(&self.run);
        }
        let result = act(self);
        if let (Some(record), Some(before)) = (&mut self.record, before) {
            record.note(before, &self.run);
        }
        result
    }

    pub fn undo(&mut self) {
        if let Some(token) = self.typed.undo.pop() {
            self.undo_this(token);
        }
    }

    pub fn tasks(&self) -> Vec<Task> {
        if self.record.is_some() {
            return every_task(&self.run);
        }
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
        if let Ok(receipt) = self.as_user(|own| own.run.try_submit(edit)) {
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
        let folder = rng.pick(&folders).copied();
        let mut people: Vec<_> = catalog.contacts.keys().copied().collect();
        people.sort();
        let person = rng.pick(&people).copied();
        let mut statuses: Vec<_> = catalog.statuses.keys().copied().collect();
        statuses.sort();
        let status = rng.pick(&statuses).copied();
        // While Wrike does not tell what there is, only text can be changed.
        let (Some(folder), Some(person), Some(status)) = (folder, person, status) else {
            return Edit::SetTitle(id, word.trim().into());
        };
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
    pub fn decide(&mut self) {
        let waiting = self.run.attention();
        let Some(item) = self.rng.pick(&waiting) else { return };
        let mine = self.rng.chance(0.6);
        if mine {
            match &item.edit {
                Edit::SetTitle(_, title) | Edit::RenameFolder(_, title) => {
                    self.typed.insisted.insert(title.clone());
                }
                Edit::CreateFolder(new) if may_have_arrived(&item.problem) => {
                    self.typed.repeated.insert(new.title.clone());
                }
                Edit::CreateTask(new) if may_have_arrived(&item.problem) => {
                    self.typed.repeated.insert(new.title.clone());
                }
                Edit::AddComment { markup, .. } if item.problem == Problem::MaybeSent => {
                    self.typed.repeated.insert(markup.clone());
                }
                _ => {}
            }
        }
        let how = if mine { Resolution::UseMine } else { Resolution::Discard };
        self.answer(item, how);
    }

    fn answer(&mut self, item: &AttentionItem, how: Resolution) {
        self.as_user(|own| {
            if let Some(record) = &mut own.record {
                record.decide(item, how, &own.run);
            }
            if !own.run.resolve(item.id, how) && how == Resolution::Discard {
                own.empty_and_discard(item);
            }
            if let Some(record) = &mut own.record {
                record.decided(item.id, &own.run);
            }
        });
    }

    /// Lets everything come to rest, with an answer to every question.
    pub fn settle(&mut self) {
        self.run.settle();
        for _ in 0..3 {
            if self.run.attention().is_empty() {
                return;
            }
            self.decide();
            self.run.settle();
        }
        while let Some(item) = self.run.attention().first() {
            self.answer(item, Resolution::Discard);
        }
        self.run.settle();
    }

    /// Lets everything come to rest without a user who asks for a full check or signs in again
    /// although nobody asked them to.
    pub fn settle_quietly(&mut self) {
        self.run.offline = false;
        self.run.sim.faults().stop();
        self.stop_trouble();
        if self.run.status().phase == model::SyncPhase::NeedsSignIn {
            self.run.step(Input::SignedIn);
        }
        for round in 0..4 {
            self.run.pass(3 * 3600);
            if self.run.status().phase == model::SyncPhase::NeedsSignIn {
                self.run.step(Input::SignedIn);
            }
            for _ in 0..if round < 2 { self.run.attention().len() } else { 0 } {
                self.decide();
            }
            while let Some(item) = self.run.attention().first().filter(|_| round >= 2) {
                self.answer(item, Resolution::Discard);
            }
        }
        self.run.pass(3 * 3600);
    }
}

/// Whether the user is asked because nobody can tell if something new is there already.
fn may_have_arrived(problem: &Problem) -> bool {
    matches!(problem, Problem::Rejected { message } if message.contains("may have arrived"))
}
