//! Runs the engine with a store on disk against the simulated Wrike. Time only passes when the
//! test says so, and everything follows from the seed.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]
#![allow(dead_code, clippy::allow_attributes, reason = "not every test file uses everything")]

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::time::Duration;

use api::request::{Item, OtherEnd};
use api::wire::{self, DatesType};
use api::{Id, NetError, Reply, Request};
use jiff::{SignedDuration, Timestamp};
use markup::Document;
use model::{
    AttentionItem, Edit, EditBatch, EditId, FieldValue, FolderId, Importance, NewTask, Receipt,
    Resolution, Schedule, Scope, SyncStatus, Task, TaskId, UndoToken,
};
use sim::Sim;
use store::{Entity, Intent, IntentState, RequestNo, Store, View};
use sync::{Activity, Engine, Input, Moment, Options, Priority, Start};
use tempfile::TempDir;

/// Every file the user attaches has the same content.
struct Attached;

impl sim::Files for Attached {
    fn read(&mut self, _: &Path) -> io::Result<Vec<u8>> {
        Ok(b"content".to_vec())
    }

    fn save(&mut self, _: &Path, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

/// A request as the engine sent it.
#[derive(Clone, Debug)]
pub struct Sent {
    pub at: Timestamp,
    pub request: Request,
    pub priority: Priority,
    /// Counts the starts of the engine.
    pub life: usize,
    /// The edit that it makes a link for.
    pub link: Option<EditId>,
}

struct Delivery {
    at: Timestamp,
    no: RequestNo,
    result: Result<Reply, NetError>,
    changes_folder: bool,
}

/// Makes certain requests fail or answer slowly, again and again.
pub type Disturb = Box<dyn Fn(&Request) -> Option<sim::Fault>>;
/// Changes an answer on its way.
pub type Rewrite = Box<dyn Fn(&Request, Reply) -> Reply>;

pub struct Run {
    pub disturb: Option<Disturb>,
    pub rewrite: Option<Rewrite>,
    /// The longest time that one step took, and all of them together.
    pub longest: Duration,
    /// Steps of more than 50 ms.
    pub slow: Vec<(Duration, String)>,
    pub busy: Duration,
    pub sim: Sim,
    dir: TempDir,
    store: Option<Store>,
    engine: Option<Engine>,
    options: Options,
    on_their_way: Vec<Delivery>,
    wake: Option<Timestamp>,
    pub sent: Vec<Sent>,
    pub life: usize,
    /// No request gets out.
    pub offline: bool,
    /// The store may fail. Then the application ends and starts again.
    pub is_fragile: bool,
    pub status: Option<SyncStatus>,
    /// How far the clock of this computer is ahead of Wrike's.
    pub clock_ahead: SignedDuration,
    /// When it was set, and how far ahead it was from then on.
    pub clock: Vec<(Timestamp, SignedDuration)>,
    steps: usize,
    /// How many of them were at the same moment.
    steps_at: (Timestamp, usize),
    /// When the engine was started.
    started: Timestamp,
}

impl Run {
    pub fn new(sim: Sim, mut options: Options) -> Self {
        options.verify = true;
        Self::fast(sim, options)
    }

    /// Without the checks in every step, for measurements.
    pub fn fast(sim: Sim, options: Options) -> Self {
        let mut run = Self {
            disturb: None,
            rewrite: None,
            longest: Duration::ZERO,
            slow: Vec::new(),
            busy: Duration::ZERO,
            sim,
            dir: temporary_directory(),
            store: None,
            engine: None,
            options,
            on_their_way: Vec::new(),
            wake: None,
            sent: Vec::new(),
            life: 0,
            offline: false,
            is_fragile: false,
            status: None,
            clock_ahead: SignedDuration::ZERO,
            clock: Vec::new(),
            steps: 0,
            steps_at: (Timestamp::UNIX_EPOCH, 0),
            started: Timestamp::UNIX_EPOCH,
        };
        run.start();
        run
    }

    /// The hand-written world, completely loaded.
    pub fn small() -> (Self, sim::SmallWorld) {
        let (sim, ids) = Sim::small();
        let mut run = Self::new(sim, Options::new(1));
        run.pass(60);
        assert!(run.status().phase == model::SyncPhase::Idle, "{:?}", run.status);
        run.sent.clear();
        (run, ids)
    }

    pub fn now(&self) -> Timestamp {
        self.sim.now().checked_add(self.clock_ahead).unwrap()
    }

    fn moment(&self) -> Moment {
        // As if the computer had started anew each time.
        let steady = self.sim.now().duration_since(self.started);
        Moment { wall: self.now(), steady: steady.unsigned_abs() }
    }

    /// Sets the clock of this computer, as the user or a time server would. The runtime notices,
    /// gives up what is on its way.
    pub fn set_clock(&mut self, ahead: SignedDuration) {
        self.clock_ahead = ahead;
        self.clock.push((self.sim.now(), ahead));
        let life = self.life;
        for delivery in std::mem::take(&mut self.on_their_way) {
            // It can crash over one of them. The next life uses the same numbers for its own.
            if self.life != life {
                break;
            }
            let lost = Err(NetError::Ambiguous { reason: "the computer slept".into() });
            self.step(Input::Reply(delivery.no, lost));
        }
        self.step(Input::Tick);
    }

    /// The same, but not even the runtime notices.
    pub fn set_clock_unnoticed(&mut self, ahead: SignedDuration) {
        self.clock_ahead = ahead;
        self.clock.push((self.sim.now(), ahead));
        self.step(Input::Tick);
    }

    pub fn dir(&self) -> &std::path::Path {
        self.dir.path()
    }

    fn start(&mut self) {
        self.life += 1;
        let mut store = Store::open(self.dir.path()).unwrap();
        self.started = self.sim.now();
        let now = self.moment();
        self.engine = Some(Engine::new(&mut store, self.options.clone(), now).unwrap());
        self.store = Some(store);
        self.step(Input::Tick);
    }

    /// Stops the application without warning and starts it again. Answers on their way are lost.
    pub fn crash(&mut self) {
        self.engine = None;
        self.store = None;
        self.on_their_way.clear();
        self.start();
    }

    pub fn view(&self) -> View<'_> {
        self.store.as_ref().unwrap().view()
    }

    pub fn store(&mut self) -> &mut Store {
        self.store.as_mut().unwrap()
    }

    pub fn step(&mut self, input: Input) {
        self.steps += 1;
        let at = self.sim.now();
        self.steps_at = if self.steps_at.0 == at { (at, self.steps_at.1 + 1) } else { (at, 1) };
        // Two thousand steps without a millisecond in between are a loop, whoever makes them.
        if self.steps >= 200_000 || self.steps_at.1 >= 2000 {
            let last = &self.sent[self.sent.len().saturating_sub(6)..];
            panic!("the engine never rests, last {last:#?} with {:#?}", self.edits_that_wait());
        }
        let now = self.moment();
        let (engine, store) = (self.engine.as_mut().unwrap(), self.store.as_mut().unwrap());
        let started = std::time::Instant::now();
        let kind = format!("{input:.90?}");
        let output = match engine.step(store, input, now) {
            Err(_) if self.is_fragile => return self.crash(),
            output => output.unwrap(),
        };
        let took = started.elapsed();
        if took > Duration::from_millis(50) {
            self.slow.push((took, kind));
        }
        self.longest = self.longest.max(took);
        self.busy += took;
        assert!(output.wake_at.is_none_or(|at| at > now.wall), "wakes at once");
        self.wake = output.wake_at;
        let start = output.start;
        if let Some(status) = output.status {
            // As the runtime does it.
            if status.last_success > self.status.as_ref().and_then(|old| old.last_success) {
                match self.store().synced_at(now.wall) {
                    Err(_) if self.is_fragile => return self.crash(),
                    noted => noted.unwrap(),
                }
            }
            self.status = Some(status);
        }
        for start in start {
            self.send(start);
        }
    }

    fn send(&mut self, start: Start) {
        let Start { no, request, priority } = start;
        let at = self.sim.now();
        let changes_folder = changes_folder(&request);
        if changes_folder {
            let is_alone = self.on_their_way.iter().all(|other| !other.changes_folder);
            assert!(is_alone, "Wrike wants changes of folders one at a time");
        }
        let link = self.link_of(&request);
        self.sent.push(Sent { at, request: request.clone(), priority, life: self.life, link });
        let (result, took) = if self.offline {
            (Err(NetError::NotSent { reason: "no network".into() }), Duration::from_millis(5))
        } else {
            if let Some(fault) = self.disturb.as_ref().and_then(|disturb| disturb(&request)) {
                self.sim.faults().next(fault);
            }
            let mut answer = self.sim.exchange(&request, &mut Attached);
            if let Some(rewrite) = &self.rewrite {
                answer.result = answer.result.map(|reply| rewrite(&request, reply));
            }
            (answer.result, answer.took.max(Duration::from_millis(1)))
        };
        let at = at.checked_add(took).unwrap();
        self.on_their_way.push(Delivery { at, no, result, changes_folder });
    }

    fn link_of(&self, request: &Request) -> Option<EditId> {
        let Request::CreateDependency { of: Item::Task(of), dependency } = request else {
            return None;
        };
        let (first, second) = match &dependency.other {
            OtherEnd::Predecessor(other) => (other, of),
            OtherEnd::Successor(other) => (of, other),
        };
        let view = self.view();
        let task = |id| view.task_by_remote(id).unwrap();
        let ends = (task(first), task(second));
        let on_their_way = self.edits().into_iter().filter(|e| e.state == IntentState::Sending);
        let is_it = |edit: &Intent| {
            matches!(edit.edit,
            Edit::AddLink { predecessor, successor, .. } if ends == (Some(predecessor), Some(successor)))
        };
        on_their_way.filter(is_it).map(|edit| edit.id).next()
    }

    /// Lets this many seconds pass.
    pub fn pass(&mut self, seconds: i64) {
        self.pass_for(SignedDuration::from_secs(seconds));
    }

    pub fn pass_for(&mut self, time: SignedDuration) {
        let end = self.sim.now().checked_add(time).unwrap();
        loop {
            let next = self.on_their_way.iter().enumerate().min_by_key(|(_, d)| (d.at, d.no));
            let answer = next.map(|(place, delivery)| (delivery.at, place));
            let wake = self.wake.map(|at| at.checked_sub(self.clock_ahead).unwrap());
            let at = answer.map(|(at, _)| at).into_iter().chain(wake).min();
            let Some(at) = at.filter(|at| *at <= end) else { break };
            self.sim.advance_to(at);
            match answer {
                Some((arrival, place)) if arrival <= at => {
                    let delivery = self.on_their_way.remove(place);
                    self.step(Input::Reply(delivery.no, delivery.result));
                }
                _ => self.step(Input::Tick),
            }
        }
        self.sim.advance_to(end);
    }

    /// Passes time until a condition holds.
    pub fn pass_until(&mut self, seconds: i64, mut done: impl FnMut(&Self) -> bool) {
        for _ in 0..seconds {
            if done(self) {
                return;
            }
            self.pass(1);
        }
        assert!(done(self), "it did not happen within {seconds} seconds");
    }

    pub fn submit(&mut self, edit: Edit) -> Receipt {
        self.try_submit(edit).unwrap()
    }

    pub fn try_submit(&mut self, edit: Edit) -> Result<Receipt, store::StoreError> {
        self.try_submit_all(vec![edit])
    }

    /// Several edits as one action of the user.
    pub fn try_submit_all(&mut self, edits: Vec<Edit>) -> Result<Receipt, store::StoreError> {
        let now = self.now();
        let batch = EditBatch { label: "Change it".into(), edits };
        let (receipt, _) = self.store().submit(&batch, now)?;
        self.step(Input::Tick);
        Ok(receipt)
    }

    pub fn undo(&mut self, token: UndoToken) -> bool {
        let now = self.now();
        let is_done = self.store().undo(token, now).is_ok();
        self.step(Input::Tick);
        is_done
    }

    pub fn resolve(&mut self, edit: EditId, how: Resolution) -> bool {
        let is_done = self.store().write(|tx| tx.resolve(edit, how)).is_ok();
        self.step(Input::Tick);
        is_done
    }

    pub fn status(&self) -> &SyncStatus {
        self.status.as_ref().unwrap()
    }

    pub fn attention(&self) -> Vec<AttentionItem> {
        self.view().attention().unwrap()
    }

    pub fn pending(&self) -> usize {
        self.view().pending_count().unwrap()
    }

    pub fn id(&self, remote: &Id) -> TaskId {
        self.view().task_by_remote(remote).unwrap().unwrap()
    }

    /// The task as the user sees it.
    pub fn task(&self, remote: &Id) -> Option<Task> {
        let view = self.view();
        view.task_by_remote(remote).unwrap().and_then(|id| view.task(id).unwrap())
    }

    pub fn view_folder(&mut self, remote: &Id) {
        let folder = self.view().folder_by_remote(remote).unwrap().unwrap();
        self.step(Input::Viewing { scope: Some(Scope::Folder(folder)), task: None });
    }

    pub fn open(&mut self, remote: &Id) {
        let task = Some(self.id(remote));
        self.step(Input::Viewing { scope: None, task });
    }

    /// Every edit that was ever made, with its state.
    pub fn edits(&self) -> Vec<store::Intent> {
        let view = self.view();
        (1..).map_while(|id| view.intent(EditId(id)).ok()).collect()
    }

    fn edits_that_wait(&self) -> Vec<store::Intent> {
        self.edits().into_iter().filter(|intent| intent.state.is_live()).collect()
    }

    /// Lets everything come to rest. A task that was erased is only believed to be gone after ten
    /// minutes, and what hung below it may be noticed after that.
    pub fn settle(&mut self) {
        self.offline = false;
        self.sim.faults().stop();
        self.step(Input::SignedIn);
        self.step(Input::Activity(Activity::Active));
        self.step(Input::Viewing { scope: None, task: None });
        for _ in 0..15 {
            self.step(Input::SyncNow);
            self.pass(4 * 60);
            let is_answered = self.attention().is_empty();
            if self.sim.is_settled() && (!is_answered || self.differences().is_empty()) {
                break;
            }
        }
    }

    /// The same data on both sides, and nothing left to do.
    pub fn check(&mut self) {
        let wrong = self.store().verify().unwrap();
        assert!(wrong.is_empty(), "{wrong:#?}");
        let differences = self.differences();
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }

    pub fn differences(&self) -> Vec<String> {
        let mut differences = Vec::new();
        for intent in self.edits() {
            if intent.state.is_live() {
                differences.push(format!("never finished: {intent:#?}"));
            }
        }
        if !differences.is_empty() {
            return differences;
        }
        let (ours, theirs) = (self.ours(), self.theirs());
        let ids: BTreeSet<&Id> = ours.tasks.keys().chain(theirs.tasks.keys()).collect();
        for id in ids {
            match (ours.tasks.get(id), theirs.tasks.get(id)) {
                (Some(here), Some(there)) if here != there => {
                    let lines = |row: &Row| format!("{row:#?}");
                    let (here, there) = (lines(here), lines(there));
                    let pairs = here.lines().zip(there.lines()).filter(|(a, b)| a != b);
                    let pairs: Vec<_> = pairs.take(6).collect();
                    differences.push(format!("{id:?} here and there: {pairs:#?}"));
                }
                (Some(row), None) => {
                    differences.push(format!("{id:?} is only here: {row:?}"));
                }
                (None, Some(_)) => differences.push(format!("{id:?} is only there")),
                _ => {}
            }
        }
        for link in ours.links.symmetric_difference(&theirs.links) {
            differences.push(format!("only on one side: {link:?}"));
        }
        if ours.folders != theirs.folders {
            differences.push(format!("folders: {:#?} and {:#?}", ours.folders, theirs.folders));
        }
        differences.extend(self.missing_comments());
        differences
    }

    /// Comments from before are only loaded for tasks that were opened.
    fn missing_comments(&self) -> Vec<String> {
        let (view, world) = (self.view(), self.sim.world());
        let mut missing = Vec::new();
        for comment in world.comments() {
            let (Some(task), Some(made)) = (comment.task_id, comment.created_date) else {
                continue;
            };
            let is_live = |task: wire::Task| task.scope.is_some_and(|scope| !scope.is_deleted());
            if made <= world.start() || !world.task(&task).is_some_and(is_live) {
                continue;
            }
            let lid = view.task_by_remote(&task).unwrap();
            let detail = lid.and_then(|lid| view.detail(lid).unwrap());
            let is_here = detail.is_some_and(|detail| {
                detail.comments.iter().any(|own| {
                    let id = view.remote_id(Entity::Comment(own.id)).unwrap();
                    id.as_ref() == Some(&comment.id)
                })
            });
            if !is_here {
                missing.push(format!("{:?} on {task:?} from {made} is missing", comment.id));
            }
        }
        missing
    }

    /// Opens every task as a user would, and compares its comments with Wrike's.
    pub fn check_comments(&mut self) {
        type Said = BTreeMap<Id, (Document, Option<Id>)>;
        let mut there: BTreeMap<Id, Said> = BTreeMap::new();
        for comment in self.sim.world().comments() {
            let Some(task) = comment.task_id else { continue };
            let text = Document::parse(&comment.text.unwrap_or_default());
            let root = comment.root_comment_id.filter(|id| !id.is_empty());
            there.entry(task).or_default().insert(comment.id, (text, root));
        }
        let ids: Vec<Id> = self.sim.world().tasks().into_iter().map(|task| task.id).collect();
        for id in ids {
            let Some(task) = self.task(&id).map(|task| task.id) else { continue };
            self.open(&id);
            self.pass(90);
            let view = self.view();
            let remote = |comment| view.remote_id(Entity::Comment(comment)).unwrap();
            let comments = view.detail(task).unwrap().unwrap().comments;
            let here: Said = comments
                .into_iter()
                .map(|own| {
                    let root = own.reply_to.and_then(remote);
                    (remote(own.id).unwrap_or_default(), (Document::parse(&own.markup), root))
                })
                .collect();
            assert_eq!(here, there.remove(&id).unwrap_or_default(), "the comments of {id:?}");
        }
    }

    /// Never more than 320 requests in 60 seconds, and never the same one again and again.
    pub fn check_budget(&self) {
        let mut times: BTreeMap<String, Vec<Timestamp>> = BTreeMap::new();
        for sent in &self.sent {
            times.entry(format!("{:?}", sent.request)).or_default().push(sent.at);
        }
        for (request, times) in &times {
            for few in times.windows(60) {
                let passed = few[59].as_second() - few[0].as_second();
                assert!(passed > 5 * 60, "60 times in {passed} seconds: {request}");
            }
        }
        for (first, sent) in self.sent.iter().enumerate() {
            let end = sent.at.checked_add(SignedDuration::from_mins(1)).unwrap();
            let count = self.sent[first..]
                .iter()
                .take_while(|other| other.at < end && other.life == sent.life)
                .count();
            assert!(count <= 320, "{count} requests in a minute");
        }
    }

    fn ours(&self) -> Content {
        let view = self.view();
        let catalog = view.catalog().unwrap();
        let mut content = Content::default();
        let task_id = |id: TaskId| view.remote_id(Entity::Task(id)).unwrap();
        for lid in (1..5000).map(TaskId) {
            let Some(remote) = task_id(lid) else { continue };
            let Some(task) = view.server_task(lid).unwrap() else { continue };
            let detail = view.detail(lid).unwrap();
            let (Some(detail), Some(shown)) = (detail, view.task(lid).unwrap()) else {
                // The user sees nothing of a task whose deletion waits for a decision.
                continue;
            };
            assert_eq!(Task { sync: task.sync, ..shown }, task, "shown is not what Wrike has");
            for (link, _) in detail.links {
                let ends = (task_id(link.predecessor), task_id(link.successor));
                if let (Some(first), Some(second)) = ends {
                    let id = view.remote_id(Entity::Link(link.id)).unwrap();
                    let kind = format!("{:?} {}", link.kind, link.lag);
                    content.links.insert((id.unwrap_or_default(), first, second, kind));
                }
            }
            content.tasks.insert(
                remote,
                Row {
                    title: task.title,
                    description: Document::parse(&detail.description),
                    status: view.remote_status(task.status).unwrap(),
                    importance: task.importance,
                    schedule: whole(task.schedule),
                    assignees: task
                        .assignees
                        .iter()
                        .filter_map(|id| view.remote_contact(*id).unwrap())
                        .collect(),
                    folders: task
                        .folders
                        .iter()
                        .filter_map(|id| view.remote_folder(*id).unwrap())
                        .collect(),
                    parents: task.parents.iter().filter_map(|id| task_id(*id)).collect(),
                    rank: task.rank,
                    files: task.attachment_count,
                    texts: task
                        .fields
                        .into_iter()
                        .filter_map(|(id, value)| match value {
                            FieldValue::Text(text) => {
                                Some((view.remote_field(id).unwrap().unwrap(), words(&text)))
                            }
                            _ => None,
                        })
                        .collect(),
                },
            );
        }
        for folder in catalog.folders.values() {
            let id = view.remote_folder(folder.id).unwrap().unwrap();
            let parents =
                folder.parents.iter().filter_map(|id| view.remote_folder(*id).unwrap()).collect();
            content.folders.insert(id, (folder.title.clone(), parents));
        }
        content
    }

    fn theirs(&self) -> Content {
        let world = self.sim.world();
        let root = world.root_folder();
        let mut content = Content::default();
        let set = |ids: Option<Vec<Id>>| -> BTreeSet<Id> {
            ids.into_iter().flatten().filter(|id| id != root).collect()
        };
        let fields = world.custom_fields().into_iter();
        let text_fields: BTreeSet<Id> = fields
            .filter(|field| field.kind == Some(wire::CustomFieldType::Text))
            .map(|field| field.id)
            .collect();
        let texts = |values: Option<Vec<wire::CustomFieldValue>>| -> BTreeMap<Id, String> {
            let values = values.into_iter().flatten().filter(|told| text_fields.contains(&told.id));
            let html = |told: &wire::CustomFieldValue| told.value.clone().unwrap_or_default();
            values
                .map(|told| (told.id.clone(), words(&Document::parse(&html(&told)).plain_text())))
                .filter(|(_, text)| !text.is_empty())
                .collect()
        };
        let is_live = |scope: &Option<wire::ItemScope>| !scope.as_ref().unwrap().is_deleted();
        for task in world.tasks().into_iter().filter(|task| is_live(&task.scope)) {
            content.tasks.insert(
                task.id,
                Row {
                    title: task.title.unwrap(),
                    description: Document::parse(&task.description.unwrap_or_default()),
                    status: task.custom_status_id,
                    importance: match task.importance {
                        Some(wire::Importance::High) => Importance::High,
                        Some(wire::Importance::Low) => Importance::Low,
                        _ => Importance::Normal,
                    },
                    schedule: whole(schedule(&task.dates.unwrap_or_default())),
                    assignees: set(task.responsible_ids),
                    folders: set(task.parent_ids),
                    parents: set(task.super_task_ids),
                    rank: task.priority.unwrap(),
                    files: u32::try_from(task.attachment_count.unwrap_or(0)).unwrap(),
                    texts: texts(task.custom_fields),
                },
            );
        }
        for link in world.dependencies() {
            let kind = link.relation_type.unwrap();
            let kind = match kind {
                wire::RelationType::FinishToStart => model::LinkKind::FinishToStart,
                wire::RelationType::StartToStart => model::LinkKind::StartToStart,
                wire::RelationType::FinishToFinish => model::LinkKind::FinishToFinish,
                _ => model::LinkKind::StartToFinish,
            };
            let (first, second) = (link.predecessor_id.unwrap(), link.successor_id.unwrap());
            if content.tasks.contains_key(&first) && content.tasks.contains_key(&second) {
                let kind = format!("{kind:?} {}", link.lag_time.unwrap_or(0));
                content.links.insert((link.id, first, second, kind));
            }
        }
        for folder in world.folders() {
            if folder.scope == Some(wire::ItemScope::WsFolder) {
                let parents = set(folder.parent_ids);
                content.folders.insert(folder.id, (folder.title.unwrap(), parents));
            }
        }
        content
    }
}

#[derive(Debug, Default)]
struct Content {
    tasks: BTreeMap<Id, Row>,
    links: BTreeSet<(Id, Id, Id, String)>,
    folders: BTreeMap<Id, (String, BTreeSet<Id>)>,
}

/// What is compared of a task.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    title: String,
    description: Document,
    status: Option<Id>,
    importance: Importance,
    schedule: Schedule,
    assignees: BTreeSet<Id>,
    folders: BTreeSet<Id>,
    parents: BTreeSet<Id>,
    rank: String,
    files: u32,
    /// Custom fields with text.
    texts: BTreeMap<Id, String>,
}

/// Without differences in white space.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn whole(schedule: Schedule) -> Schedule {
    match schedule {
        Schedule::Backlog { duration } => {
            Schedule::Backlog { duration: duration.filter(|minutes| *minutes != 0) }
        }
        other => other,
    }
}

pub fn schedule(dates: &wire::TaskDates) -> Schedule {
    match (&dates.kind, dates.start, dates.due) {
        (Some(DatesType::Milestone), _, Some(due)) => Schedule::Milestone { due },
        (Some(DatesType::Planned), Some(start), Some(due)) => Schedule::Planned {
            start,
            due,
            duration: dates.duration.unwrap_or(0),
            work_on_weekends: dates.work_on_weekends.unwrap_or(false),
        },
        _ => Schedule::Backlog { duration: dates.duration },
    }
}

/// In memory if possible, because the store waits for the disk after every write.
fn temporary_directory() -> TempDir {
    tempfile::tempdir_in("/dev/shm").or_else(|_| tempfile::tempdir()).unwrap()
}

pub fn new_task(run: &Run, title: &str, folder: &Id) -> Edit {
    new_task_in(run.view().folder_by_remote(folder).unwrap().unwrap(), title)
}

pub fn new_task_in(folder: FolderId, title: &str) -> Edit {
    Edit::CreateTask(NewTask {
        title: title.into(),
        folder: Some(folder),
        parent: None,
        status: None,
        schedule: Schedule::UNSCHEDULED,
        assignees: vec![],
        importance: Importance::Normal,
        description: String::new(),
        place: None,
    })
}

pub fn count(run: &Run, is_it: impl Fn(&Request) -> bool) -> usize {
    run.sent.iter().filter(|sent| is_it(&sent.request)).count()
}

pub fn changes_folder(request: &Request) -> bool {
    matches!(
        request,
        Request::CreateFolder { .. } | Request::UpdateFolder { .. } | Request::DeleteFolder { .. }
    )
}

pub fn is_create(request: &Request) -> bool {
    matches!(request, Request::CreateTask { .. })
}
