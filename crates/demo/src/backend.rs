//! The in-memory implementation of [`Backend`].

use std::collections::HashMap;
use std::fmt;
use std::future::ready;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use jiff::Timestamp;
use model::{
    AttachmentId, AttentionItem, Backend, BackendError, Catalog, Changes, ContactId, Dictionaries,
    DownloadProgress, Edit, EditBatch, EditId, Event, FileUse, FolderCounts, FolderId, NewVersion,
    News, Receipt, Reply, Resolution, Scope, SearchHit, SearchQuery, SyncPhase, SyncStatus,
    TaskDetail, TaskId, TaskPatch, TaskSet, UndoToken,
};

use crate::clock::Clock;
use crate::dataset::DataSet;
use crate::downloads::Downloads;
use crate::files::Files;
use crate::script::{Script, Step};
use crate::search;
use crate::timer::Timer;
use crate::typos::{self, Typos};
use crate::world::{Touched, World};

/// How the backend behaves apart from its data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// How long every answer takes. Events and later edits are delayed with it.
    pub latency: Duration,
    pub sending: Sending,
}

/// When the pretended server confirms an edit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sending {
    /// Together with the edit, which is therefore never seen as pending.
    #[default]
    AtOnce,
    After(Duration),
    /// Only on [`DemoBackend::send_now`] or [`Backend::sync_now`], as if Wrike were slow.
    OnRequest,
}

/// A complete backend without disk or network. Cloning gives another handle to the same data.
///
/// ```
/// use demo::{DemoBackend, known::folders};
/// use model::{Backend, Scope};
///
/// let backend = DemoBackend::new();
/// let reply = backend.tasks(Scope::Folder(folders::HARBOR_DRONE));
/// ```
#[derive(Clone)]
pub struct DemoBackend(Arc<Inner>);

struct Inner {
    clock: Clock,
    options: Options,
    state: Mutex<Shared>,
    timer: Arc<Timer>,
    files: Files,
    downloads: Arc<Downloads>,
}

struct Shared {
    world: World,
    phase: SyncPhase,
    last_success: Timestamp,
    /// What subscribers were last told, to report only changes.
    told: (usize, usize),
    told_catalog: Arc<Catalog>,
    subscribers: Vec<Sender<Event>>,
    viewing: (Option<Scope>, Option<TaskId>),
    local: HashMap<String, String>,
    typos: Typos,
    /// The latest version, and who waits for one other than the one they name.
    latest: Option<NewVersion>,
    waiting: Vec<(String, Sender<Result<NewVersion, BackendError>>)>,
}

impl Default for DemoBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DemoBackend {
    /// The standard plan with the clock held at Monday 2027-01-18 10:00 and immediate answers.
    /// Everything is the same on every run: use it for tests and golden images.
    pub fn new() -> Self {
        let clock = Clock::fixed();
        Self::with(DataSet::new(&clock), clock, Options::default())
    }

    /// The standard plan moved to surround today, for trying things out by hand. Edits stay
    /// pending for a moment, as they do with the real server.
    pub fn interactive() -> Self {
        Self::interactive_with(Duration::ZERO)
    }

    /// The same, with answers that take a while.
    pub fn interactive_with(latency: Duration) -> Self {
        let clock = Clock::system();
        let sending = Sending::After(Duration::from_millis(900));
        Self::with(DataSet::new(&clock), clock, Options { latency, sending })
    }

    /// Use the same clock for the data and the backend.
    pub fn with(data: DataSet, clock: Clock, options: Options) -> Self {
        let last_success = data.last_sync;
        let world = World::new(data, clock.now().timestamp());
        let told = (world.pending(), world.attention().len());
        let told_catalog = Arc::clone(world.catalog());
        let state = Mutex::new(Shared {
            world,
            phase: SyncPhase::Idle,
            last_success,
            told,
            told_catalog,
            subscribers: Vec::new(),
            viewing: (None, None),
            local: HashMap::new(),
            typos: Typos::default(),
            latest: None,
            waiting: Vec::new(),
        });
        Self(Arc::new(Inner {
            clock,
            options,
            state,
            timer: Arc::default(),
            downloads: Arc::default(),
            files: Files::default(),
        }))
    }

    pub fn clock(&self) -> &Clock {
        &self.0.clock
    }

    /// From now on, this version can be installed.
    pub fn publish(&self, version: NewVersion) {
        let mut state = self.0.lock();
        let waiting = std::mem::take(&mut state.waiting);
        let (told, others) = waiting.into_iter().partition(|(than, _)| *than != version.number);
        let told: Vec<(String, Sender<_>)> = told;
        state.waiting = others;
        state.latest = Some(version.clone());
        drop(state);
        for (_, waiting) in told {
            let _ = waiting.try_send(Ok(version.clone()));
        }
    }

    /// Whether somebody waits for a new version.
    pub fn is_asked_for_versions(&self) -> bool {
        self.0.lock().waiting.iter().any(|(_, waiting)| !waiting.is_closed())
    }

    /// The last value given to [`Backend::set_viewing`].
    pub fn viewing(&self) -> (Option<Scope>, Option<TaskId>) {
        self.0.lock().viewing
    }

    /// Changes something as another person, which may be news for the user. Returns the tasks this created.
    pub fn colleague(&self, who: ContactId, edit: &Edit) -> Result<Vec<TaskId>, BackendError> {
        let now = self.0.now();
        let mut state = self.0.lock();
        let (created, touched) = state.world.colleague(who, edit, now)?;
        state.changed(touched);
        Ok(created)
    }

    /// The next edit that is sent will be refused with this explanation. Can be called several
    /// times to refuse several edits.
    pub fn refuse_next(&self, message: impl Into<String>) {
        self.0.lock().world.refuse_next.push_back(message.into());
    }

    /// Refuses every edit for which `rule` returns an explanation. Replaces the previous rule.
    /// The rule must not call the backend.
    pub fn refuse_when(&self, rule: impl Fn(&Edit) -> Option<String> + Send + Sync + 'static) {
        self.0.lock().world.rule = Some(Box::new(rule));
    }

    /// Changes the connection. Edits wait while it is anything but idle or syncing.
    pub fn set_phase(&self, phase: SyncPhase) {
        let mut state = self.0.lock();
        state.phase = phase;
        let status = state.status();
        state.tell(&Event::Sync(status));
        drop(state);
        self.0.schedule_sending();
    }

    /// Confirms all waiting edits, including those the data set starts with.
    pub fn send_now(&self) {
        self.0.send(true);
    }

    /// Runs a script with its waits, in the background. Steps that no longer make sense, because
    /// the user deleted the task for example, are skipped.
    pub fn play(&self, script: Script) {
        let mut wait = Duration::ZERO;
        for (pause, step) in script.0 {
            wait += pause;
            let inner = Arc::downgrade(&self.0);
            self.0.timer.after(wait, move || {
                if let Some(inner) = inner.upgrade() {
                    let _ = Self(inner).step(&step);
                }
            });
        }
    }

    /// Runs a script without its waits, stopping at the first step that fails.
    pub fn play_now(&self, script: &Script) -> Result<(), BackendError> {
        script.0.iter().try_for_each(|(_, step)| self.step(step))
    }

    fn step(&self, step: &Step) -> Result<(), BackendError> {
        match step {
            Step::Colleague(who, edit) => self.colleague(*who, edit).map(|_| ()),
            Step::Phase(phase) => {
                self.set_phase(phase.clone());
                Ok(())
            }
            Step::RefuseNext(message) => {
                self.refuse_next(message.clone());
                Ok(())
            }
        }
    }

    /// Does the work now, or after the artificial latency. Either way it happens even if nobody
    /// waits for the reply, and in the order of the calls.
    fn reply<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Arc<Inner>) -> Result<T, BackendError> + Send + 'static,
    ) -> Reply<T> {
        if self.0.options.latency.is_zero() {
            return Box::pin(ready(work(&self.0)));
        }
        let (sender, receiver) = async_channel::bounded(1);
        let inner = Arc::downgrade(&self.0);
        self.0.timer.after(self.0.options.latency, move || {
            if let Some(inner) = inner.upgrade() {
                // The caller may have lost interest.
                let _ = sender.try_send(work(&inner));
            }
        });
        answer(receiver)
    }
}

fn answer<T: Send + 'static>(receiver: Receiver<Result<T, BackendError>>) -> Reply<T> {
    Box::pin(async move {
        let closed = |_| Err(BackendError::Storage("the application is closing".to_owned()));
        receiver.recv().await.unwrap_or_else(closed)
    })
}

impl Inner {
    fn now(&self) -> Timestamp {
        self.clock.now().timestamp()
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        // A panic elsewhere must not take the demo down with it.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An edit was accepted or came back: show it, and send it when its time comes.
    fn accepted(self: &Arc<Self>, mut state: MutexGuard<'_, Shared>, mut touched: Touched) {
        if self.options.sending == Sending::AtOnce && state.connected() {
            touched.extend(state.world.send(self.now(), false));
        }
        state.changed(touched);
        drop(state);
        self.schedule_sending();
    }

    fn schedule_sending(self: &Arc<Self>) {
        match self.options.sending {
            Sending::AtOnce => self.send(false),
            Sending::After(wait) => {
                let inner = Arc::downgrade(self);
                self.timer.after(wait, move || {
                    if let Some(inner) = inner.upgrade() {
                        inner.send(false);
                    }
                });
            }
            Sending::OnRequest => {}
        }
    }

    fn send(&self, held_too: bool) {
        let mut state = self.lock();
        if state.connected() {
            let touched = state.world.send(self.now(), held_too);
            state.changed(touched);
        }
    }
}

impl Shared {
    fn connected(&self) -> bool {
        matches!(self.phase, SyncPhase::Idle | SyncPhase::Syncing { .. })
    }

    fn status(&self) -> SyncStatus {
        SyncStatus {
            phase: self.phase.clone(),
            last_success: Some(self.last_success),
            pending: self.world.pending(),
        }
    }

    /// Announces new content, then new counts, in one go so that events keep their order.
    fn changed(&mut self, touched: Touched) {
        if !Arc::ptr_eq(self.world.catalog(), &self.told_catalog) {
            self.told_catalog = Arc::clone(self.world.catalog());
            self.tell(&Event::CatalogChanged);
        }
        if !touched.is_empty() {
            self.world.generation += 1;
            let generation = self.world.generation;
            let tasks = touched.into_iter().collect();
            self.tell(&Event::Changed(Changes { generation, tasks, reset: false }));
        }
        let now = (self.world.pending(), self.world.attention().len());
        let before = std::mem::replace(&mut self.told, now);
        if before.0 != now.0 {
            let status = self.status();
            self.tell(&Event::Sync(status));
        }
        if before.1 != now.1 {
            self.tell(&Event::Attention(now.1));
        }
    }

    fn tell(&mut self, event: &Event) {
        // The channels have no limit, so sending fails only when the receiver is gone.
        self.subscribers.retain(|subscriber| subscriber.try_send(event.clone()).is_ok());
    }
}

impl Backend for DemoBackend {
    fn catalog(&self) -> Arc<Catalog> {
        Arc::clone(self.0.lock().world.catalog())
    }

    fn tasks(&self, scope: Scope) -> Reply<TaskSet> {
        self.reply(move |inner| inner.lock().world.tasks(scope))
    }

    fn patch(&self, scope: Scope, ids: Vec<TaskId>) -> Reply<TaskPatch> {
        self.reply(move |inner| inner.lock().world.patch(scope, &ids))
    }

    fn folder_counts(&self) -> Reply<FolderCounts> {
        self.reply(|inner| Ok(inner.lock().world.view().folder_counts()))
    }

    fn detail(&self, task: TaskId) -> Reply<TaskDetail> {
        self.reply(move |inner| inner.lock().world.detail(task))
    }

    fn search(&self, query: SearchQuery) -> Reply<Vec<SearchHit>> {
        self.reply(move |inner| Ok(search::run(&inner.lock().world, &query)))
    }

    fn submit(&self, batch: EditBatch) -> Reply<Receipt> {
        self.reply(move |inner| {
            let mut state = inner.lock();
            let (receipt, touched) = state.world.submit(&batch, inner.now())?;
            inner.accepted(state, touched);
            Ok(receipt)
        })
    }

    fn undo(&self, token: UndoToken) -> Reply<Receipt> {
        self.reply(move |inner| {
            let mut state = inner.lock();
            let (receipt, touched) = state.world.undo(token, inner.now())?;
            inner.accepted(state, touched);
            Ok(receipt)
        })
    }

    fn attention(&self) -> Reply<Vec<AttentionItem>> {
        self.reply(|inner| Ok(inner.lock().world.attention()))
    }

    fn resolve(&self, edit: EditId, how: Resolution) -> Reply<()> {
        self.reply(move |inner| {
            let mut state = inner.lock();
            let touched = state.world.resolve_problem(edit, how, inner.now())?;
            inner.accepted(state, touched);
            Ok(())
        })
    }

    fn take_news(&self) -> Reply<Vec<News>> {
        self.reply(|inner| Ok(inner.lock().world.take_news()))
    }

    fn set_viewing(&self, scope: Option<Scope>, task: Option<TaskId>) {
        self.0.lock().viewing = (scope, task);
    }

    /// Reports a short sync. While offline it only repeats that there is no connection.
    fn sync_now(&self) {
        let mut state = self.0.lock();
        if state.connected() {
            state.phase = SyncPhase::Syncing { done: 0, total: None };
            let status = state.status();
            state.tell(&Event::Sync(status));
            let touched = state.world.send(self.0.now(), false);
            state.changed(touched);
            state.phase = SyncPhase::Idle;
            state.last_success = self.0.now();
        }
        let status = state.status();
        state.tell(&Event::Sync(status));
    }

    /// Changes the choice in the catalog; the demo keeps the tasks of all spaces.
    fn set_synced(&self, spaces: Vec<FolderId>) -> Reply<()> {
        self.reply(move |inner| {
            let mut state = inner.lock();
            if spaces.iter().any(|space| !state.world.catalog().spaces.contains(space)) {
                return Err(BackendError::NotFound);
            }
            state.world.set_synced(&spaces);
            state.changed(Touched::new());
            Ok(())
        })
    }

    fn attachment_file(&self, attachment: AttachmentId) -> Reply<PathBuf> {
        let get = move |inner: &Arc<Inner>| {
            let state = inner.lock();
            let found = state.world.attachment(attachment).ok_or(BackendError::NotFound)?;
            let added = state.world.added_file(attachment);
            let connected = state.connected();
            inner.files.get(found, added, connected)
        };
        let size = {
            let state = self.0.lock();
            let is_far = state.connected()
                && !self.0.options.latency.is_zero()
                && state.world.added_file(attachment).is_none()
                && !self.0.files.has(attachment);
            state.world.attachment(attachment).filter(|_| is_far).and_then(|file| file.size)
        };
        let (sender, receiver) = async_channel::bounded(1);
        let (waiting, inner) = (sender.clone(), Arc::downgrade(&self.0));
        let is_wanted = move || !waiting.is_closed();
        let arrived = move || {
            if let Some(inner) = inner.upgrade().filter(|_| !sender.is_closed()) {
                let _ = sender.try_send(get(&inner));
            }
        };
        let downloads = &self.0.downloads;
        if downloads.begin(&self.0.timer, attachment, size.unwrap_or(0), is_wanted, arrived) {
            return answer(receiver);
        }
        self.reply(get)
    }

    /// The addresses of the demo end with the names of files.
    fn pictures(
        &self,
        task: TaskId,
        addresses: Vec<String>,
    ) -> Reply<Vec<Result<AttachmentId, BackendError>>> {
        self.reply(move |inner| {
            let state = inner.lock();
            let detail = state.world.detail(task)?;
            let file = |address: &String| {
                let name = address.strip_prefix("https://example.com/attachments/");
                let file = detail.attachments.iter().find(|file| Some(file.name.as_str()) == name);
                file.map(|file| file.id).ok_or(BackendError::NotFound)
            };
            Ok(addresses.iter().map(file).collect())
        })
    }

    fn attachment_progress(&self, attachment: AttachmentId) -> Receiver<DownloadProgress> {
        self.0.downloads.follow(attachment)
    }

    fn file_use(&self) -> Reply<FileUse> {
        self.reply(|inner| Ok(inner.files.usage()))
    }

    fn set_file_limit(&self, bytes: u64) -> Reply<FileUse> {
        self.reply(move |inner| Ok(inner.files.set_limit(bytes)))
    }

    fn forget_files(&self) -> Reply<FileUse> {
        self.reply(|inner| Ok(inner.files.forget()))
    }

    fn keep_file(&self, name: String, bytes: Vec<u8>) -> Reply<PathBuf> {
        self.reply(move |inner| inner.files.keep(&name, &bytes))
    }

    fn newer_version(&self, than: String) -> Reply<NewVersion> {
        let (sender, receiver) = async_channel::bounded(1);
        let mut state = self.0.lock();
        match state.latest.clone().filter(|latest| latest.number != than) {
            Some(latest) => {
                let _ = sender.try_send(Ok(latest));
            }
            None => state.waiting.push((than, sender)),
        }
        answer(receiver)
    }

    fn misspelled(&self, text: String) -> Reply<Vec<Range<usize>>> {
        self.reply(move |inner| {
            let state = inner.lock();
            Ok(state.typos.find(&text, state.world.catalog()))
        })
    }

    fn corrections(&self, word: String) -> Reply<Vec<String>> {
        self.reply(move |_| Ok(typos::corrections(&word).unwrap_or_default()))
    }

    fn learn_word(&self, word: String) -> Reply<()> {
        self.reply(move |inner| {
            inner.lock().typos.learn(&word);
            Ok(())
        })
    }

    fn dictionaries(&self) -> Reply<Dictionaries> {
        self.reply(|_| Ok(typos::dictionaries()))
    }

    fn load_local(&self, key: String) -> Reply<Option<String>> {
        self.reply(move |inner| Ok(inner.lock().local.get(&key).cloned()))
    }

    fn save_local(&self, key: String, value: String) -> Reply<()> {
        self.reply(move |inner| {
            inner.lock().local.insert(key, value);
            Ok(())
        })
    }

    fn sync_status(&self) -> SyncStatus {
        self.0.lock().status()
    }

    fn subscribe(&self) -> Receiver<Event> {
        let (sender, receiver) = async_channel::unbounded();
        self.0.lock().subscribers.push(sender);
        receiver
    }
}

impl fmt::Debug for DemoBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DemoBackend")
            .field("clock", &self.0.clock)
            .field("options", &self.0.options)
            .field("world", &self.0.lock().world)
            .finish_non_exhaustive()
    }
}
