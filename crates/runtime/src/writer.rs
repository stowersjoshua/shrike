//! The thread that owns the store and the engine. All writes happen here, one after another.
//!
//! The user's edits go first, and they work whatever happens to the engine: it can be missing,
//! because there is no token, or have failed. After a failure both the store and the engine start
//! again from what is on disk, which is always a complete state.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use api::Client;
use jiff::Timestamp;
use model::{BackendError, Edit, EditId, Reply, Scope, SyncPhase, TaskId};
use store::{ChangeSet, IntentState, RequestNo, Store, StoreError};

use crate::answer::{Answer, later, reply};
use crate::carrier::{Carrier, Outcome, lost};
use crate::clock::{self, JumpWatch};
use crate::disk::Lock;
use crate::engine::{Engine, Input, Maker, Step};
use crate::files::Kept;
use crate::gather::Gathered;
use crate::queue::{Lane, Queue, Taken};
use crate::shared::Shared;
use crate::{AccountError, disk};

/// How often to look at the clock at least, to notice that it jumped.
const GLANCE: Duration = Duration::from_secs(60);
/// How long to wait before starting again after a failure, and after more of them.
const PAUSES: [Duration; 3] =
    [Duration::from_secs(5), Duration::from_secs(30), Duration::from_secs(300)];

/// What one of the user's writes changed, and what is left to do once everybody knows.
pub(crate) struct Done {
    pub changes: Option<ChangeSet>,
    pub answer: Box<dyn FnOnce() + Send>,
}

pub(crate) type Work = Box<dyn FnOnce(&mut Store) -> Done + Send>;

/// Small things that the runtime remembers for itself. They are no edits, so the engine does not
/// hear of them.
#[derive(Clone, Debug)]
pub(crate) struct Notes(pub Arc<Queue<Command>>);

impl Notes {
    fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store) -> Result<T, StoreError> + Send + 'static,
    ) -> Reply<T> {
        let (answer, reply) = reply();
        let work = move |store: &mut Store| answer.give(work(store).map_err(BackendError::from));
        self.0.add(Lane::Rest, Command::Note(Box::new(work)));
        reply
    }

    pub(crate) fn load(&self, key: &'static str) -> Reply<Option<String>> {
        self.ask(move |store| store.view().load_local(key))
    }

    pub(crate) fn save(&self, key: &'static str, value: String) -> Reply<()> {
        self.ask(move |store| store.write(|tx| tx.save_local(key, &value)).map(drop))
    }
}

pub(crate) enum Command {
    Write(Work),
    /// See [`Notes`].
    Note(Box<dyn FnOnce(&mut Store) + Send>),
    Tell(Input),
    Answer {
        epoch: u64,
        no: RequestNo,
        result: Box<Outcome>,
    },
    /// There is a token that works, as far as anybody knows.
    Connect(Connector),
    /// There is no token, for this reason.
    Unconnected(AccountError),
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Write(_) => "Write",
            Self::Note(_) => "Note",
            Self::Tell(_) => "Tell",
            Self::Answer { .. } => "Answer",
            Self::Connect(_) => "Connect",
            Self::Unconnected(_) => "Unconnected",
        })
    }
}

/// Makes clients, because the connections of an old one are dead after the computer slept.
pub(crate) struct Connector(Box<dyn Fn() -> Option<Client> + Send>);

impl Connector {
    pub(crate) fn new(make: impl Fn() -> Option<Client> + Send + 'static) -> Self {
        Self(Box::new(make))
    }
}

type Opened = Answer<(), AccountError>;

pub(crate) struct Writer {
    dir: PathBuf,
    queue: Arc<Queue<Command>>,
    shared: Arc<Shared>,
    carrier: Carrier,
    maker: Maker,
    kept: Kept,
    connector: Option<Connector>,
    /// Why there is no connector, if the user has to do something about it.
    unconnected: Option<String>,
    store: Option<Store>,
    /// Which files the store has open.
    files: Vec<Option<(u64, u64)>>,
    /// Somebody deleted or replaced them.
    is_lost: bool,
    engine: Option<Box<dyn Engine>>,
    /// When the engine wants to be woken.
    wake_at: Option<Timestamp>,
    /// When to start again after a failure.
    restart_at: Option<Instant>,
    failures: usize,
    gathered: Gathered,
    jumps: JumpWatch,
    /// For an engine that starts later.
    viewing: (Option<Scope>, Option<TaskId>),
    connected: bool,
    /// Pasted files that edits name, until these are done.
    uploads: HashMap<EditId, PathBuf>,
}

impl Writer {
    /// Starts the thread and answers once the database is open.
    pub(crate) fn start(
        dir: PathBuf,
        queue: Arc<Queue<Command>>,
        shared: Arc<Shared>,
        carrier: Carrier,
        maker: Maker,
        kept: Kept,
        lock: Arc<Lock>,
    ) -> std::io::Result<(JoinHandle<()>, crate::Later<()>)> {
        let (answer, opened) = later();
        let work = move || {
            let writer = Self {
                dir,
                queue: queue.clone(),
                shared: shared.clone(),
                carrier,
                maker,
                kept,
                connector: None,
                unconnected: None,
                store: None,
                files: Vec::new(),
                is_lost: false,
                engine: None,
                wake_at: None,
                restart_at: None,
                failures: 0,
                gathered: Gathered::default(),
                jumps: JumpWatch::new(),
                viewing: (None, None),
                connected: true,
                uploads: HashMap::new(),
            };
            // The loop catches panics itself. This is for one in what it does afterward.
            let ended = catch_unwind(AssertUnwindSafe(|| writer.run(answer)));
            if ended.is_err() {
                shared.set_trouble(Some(
                    "The part that saves edits stopped. Everything you saved is safe. Start the \
                     application again."
                        .to_owned(),
                ));
            }
            // Whoever still waits gets an error instead of waiting forever.
            queue.abandon();
            // No other process may open the database before this one is done with it.
            drop(lock);
            // Last, because whoever hears this may try again at once.
            if let Ok(Err((answer, error))) = ended {
                answer.give(Err(error.into()));
            }
        };
        Ok((thread::Builder::new().name("writer".to_owned()).spawn(work)?, opened))
    }

    /// Works until the queue is closed. If the database cannot be opened, the answer is still to
    /// be given.
    fn run(mut self, opened: Opened) -> Result<(), (Opened, StoreError)> {
        if let Err(error) = self.open() {
            return Err((opened, error));
        }
        opened.give(Ok(()));
        loop {
            let taken = self.queue.take(Some(self.next_look()));
            if matches!(taken, Taken::Closed) {
                break;
            }
            match catch_unwind(AssertUnwindSafe(|| self.turn(taken))) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => self.fail(kind(&error)),
                // The log's own hook has written where it was.
                Err(_) => self.fail("a panic"),
            }
            if self.is_lost {
                // Opening them again is not safe while the readers still have the old ones.
                tracing::error!("the database was deleted or replaced while it was open");
                self.shared.set_trouble(Some(
                    "The data on this computer was deleted or replaced while the application was \
                     running, so nothing can be saved any more. Copy what you typed last, and start \
                     the application again."
                        .to_owned(),
                ));
                return Ok(());
            }
        }
        // Views may still be there while the account is being removed.
        let _ = self.flush();
        Ok(())
    }

    fn turn(&mut self, taken: Taken<Command>) -> Result<(), StoreError> {
        // Before anything else, because the engine must not take the time for what it was.
        if let Some(jump) = self.jumps.check() {
            tracing::info!(seconds = jump.as_secs(), "the clock jumped");
            self.awake()?;
        }
        if let Taken::Item(command) = taken {
            self.carry_out(command)?;
        }
        if self.wake_at.is_some_and(|at| at <= clock::now()) {
            self.wake_at = None;
            self.step(Input::Wake)?;
        }
        if self.gathered.is_due() {
            self.flush()?;
        }
        if self.restart_at.is_some_and(|at| at <= Instant::now()) {
            self.restart()?;
        }
        Ok(())
    }

    /// When to do something even if nobody asks.
    fn next_look(&self) -> Instant {
        let now = Instant::now();
        let wake = self.wake_at.map(|at| {
            now + Duration::try_from(at.duration_since(clock::now())).unwrap_or_default()
        });
        let times = [wake, self.gathered.due(), self.restart_at];
        times.into_iter().flatten().fold(now + GLANCE, Instant::min)
    }

    fn carry_out(&mut self, command: Command) -> Result<(), StoreError> {
        match command {
            Command::Write(work) => {
                let done = work(self.store()?);
                let Some(changes) = done.changes else {
                    (done.answer)();
                    return Ok(());
                };
                if disk::identities(&Store::files(&self.dir)) != self.files {
                    // It went into a file without a name. Without an answer the caller hears that
                    // it is not saved.
                    self.is_lost = true;
                    return Ok(());
                }
                self.gathered.add(changes, &self.shared);
                let told = self.flush();
                // It is saved, whatever became of the news about it.
                (done.answer)();
                told?;
                self.step(Input::Edited)
            }
            Command::Note(work) => {
                work(self.store()?);
                Ok(())
            }
            Command::Answer { epoch, no, result } => {
                if let Ok(api::Reply::Attachments(files)) = &*result {
                    self.shared.note_kinds(files);
                }
                if self.carrier.landed(epoch, no) {
                    self.step(Input::Answer(no, result))?;
                }
                Ok(())
            }
            Command::Connect(connector) => {
                self.connector = Some(connector);
                self.unconnected = None;
                self.failures = 0;
                // Requests with the old token may be on their way, so everything starts again.
                self.restart()
            }
            // The keyring was still waiting when the user signed in again.
            Command::Unconnected(_) if self.connector.is_some() => Ok(()),
            Command::Unconnected(reason) => {
                match reason {
                    AccountError::TokenMissing => {
                        self.unconnected = None;
                        self.shared.set_trouble(None);
                        self.shared.set_phase(SyncPhase::NeedsSignIn, None);
                    }
                    reason => {
                        self.unconnected = Some(reason.to_string());
                        self.shared.set_trouble(self.unconnected.clone());
                    }
                }
                Ok(())
            }
            Command::Tell(input) => self.tell(input),
        }
    }

    fn tell(&mut self, input: Input) -> Result<(), StoreError> {
        match &input {
            Input::Viewing(scope, task) => self.viewing = (*scope, *task),
            Input::Network(connected) => self.connected = *connected,
            Input::SyncNow if self.restart_at.is_some() => return self.restart(),
            Input::Awake => return self.awake(),
            _ => {}
        }
        let is_view = matches!(input, Input::Viewing(..));
        let done = self.step(input);
        if is_view {
            // Files are fetched after what the engine has just asked for.
            self.shared.set_viewing(self.viewing.1);
        }
        done
    }

    /// The computer slept or the clock was set.
    fn awake(&mut self) -> Result<(), StoreError> {
        for no in self.carrier.recall() {
            self.step(Input::Answer(no, Box::new(Err(lost("the computer slept")))))?;
        }
        self.shared.set_client(self.new_client());
        self.step(Input::Awake)
    }

    fn new_client(&self) -> Option<Client> {
        self.connector.as_ref().and_then(|connector| (connector.0)())
    }

    /// Gives the engine something to think about, and does what it says.
    fn step(&mut self, input: Input) -> Result<(), StoreError> {
        // What it wants to send now would not leave any more, and be uncertain at the next start.
        if self.shared.is_closed() {
            return Ok(());
        }
        let (Some(engine), Some(store)) = (&mut self.engine, &mut self.store) else {
            return Ok(());
        };
        let Step { send, changes, wake_at, phase, last_success } =
            engine.step(store, clock::moment(), input)?;
        self.wake_at = wake_at;
        for start in send {
            if self.shared.client().is_none() {
                // There was a problem the last time.
                self.shared.set_client(self.new_client());
            }
            self.carrier.send(self.shared.client(), start);
        }
        self.shared.set_syncing(self.carrier.is_busy());
        for changes in changes {
            self.gathered.add(changes, &self.shared);
        }
        if let Some(at) = last_success.filter(|at| Some(*at) > self.shared.status().last_success) {
            self.failures = 0;
            // What happened since then may not be here yet, and is news when it comes.
            self.store()?.synced_at(at)?;
            // The status says that everything on screen is right, so views need to know first.
            self.flush()?;
        }
        self.shared.set_phase(phase, last_success);
        Ok(())
    }

    fn store(&mut self) -> Result<&mut Store, StoreError> {
        if self.store.is_none() {
            self.open()?;
        }
        // Only to satisfy the compiler: `open` has just put it there.
        self.store.as_mut().ok_or(StoreError::NotFound)
    }

    fn open(&mut self) -> Result<(), StoreError> {
        // Opening would make a new one, and nobody would hear that the edits in the old one are gone.
        let files = Store::files(&self.dir);
        if let Some(database) = self.files.first()
            && disk::identities(&files).first() != Some(database)
        {
            self.is_lost = true;
            return Err(StoreError::NotFound);
        }
        let store = Store::open(&self.dir)?;
        let view = store.view();
        self.shared.set_catalog(view.catalog()?);
        self.shared.set_attention(view.attention_count()?);
        self.shared.set_pending(view.pending_count()?);
        self.store = Some(store);
        self.files = disk::identities(&files);
        self.follow_uploads()?;
        let needed = self.uploads.values().cloned().collect();
        self.sweep(&needed);
        Ok(())
    }

    /// Ends the engine and starts another one, if there is a token.
    fn restart(&mut self) -> Result<(), StoreError> {
        self.carrier.reset();
        self.shared.set_syncing(false);
        self.engine = None;
        self.wake_at = None;
        self.restart_at = None;
        // Opening the store anew marks what was on its way as uncertain.
        self.store = None;
        self.open()?;
        // After a failure, views may not have heard everything.
        self.flush()?;
        let client = self.new_client();
        let is_connected = client.is_some();
        self.shared.set_client(client);
        if self.connector.is_some() && !is_connected {
            self.fail("no client could be made");
            return Ok(());
        }
        self.shared.set_trouble(self.unconnected.clone());
        if !is_connected {
            return Ok(());
        }
        self.engine = Some(self.maker.make());
        self.step(Input::Start)?;
        let (scope, task) = self.viewing;
        self.step(Input::Viewing(scope, task))?;
        if self.connected { Ok(()) } else { self.step(Input::Network(false)) }
    }

    /// Something broke. What is on disk is complete, so begin again from there after a while.
    fn fail(&mut self, reason: &str) {
        tracing::error!(reason, failures = self.failures, "syncing failed and will start again");
        self.carrier.reset();
        self.shared.set_syncing(false);
        self.engine = None;
        self.store = None;
        self.wake_at = None;
        let pause = PAUSES[self.failures.min(PAUSES.len() - 1)];
        self.failures += 1;
        self.restart_at = Some(Instant::now() + pause);
        self.shared.set_trouble(Some(
            "Syncing stopped because of an internal problem and will start again by itself. Your \
             edits are kept on this computer."
                .to_owned(),
        ));
        // What was gathered may be all that views get to know about these changes.
        self.gathered.reset();
        if self.flush().is_err() {
            self.shared.set_trouble(Some(
                "The data on this computer cannot be used right now. Check that the disk is not \
                 full. The application keeps trying."
                    .to_owned(),
            ));
        }
    }

    /// Tells everybody what changed.
    fn flush(&mut self) -> Result<(), StoreError> {
        if self.gathered.has_gaps() {
            let view = self.store()?.view();
            let (generation, attention) = (view.generation()?, view.attention_count()?);
            self.gathered.renew(generation, attention);
        }
        if !self.gathered.is_empty() {
            let catalog = match self.gathered.has_catalog() {
                true => Some(self.store()?.view().catalog()?),
                false => None,
            };
            self.gathered.publish(&self.shared, catalog);
            self.follow_uploads()?;
        }
        Ok(())
    }

    /// Deletes pasted files that Wrike has. Those of an upload that was taken back stay for a
    /// while, because taking it back can be taken back as well.
    fn follow_uploads(&mut self) -> Result<(), StoreError> {
        if self.kept.is_empty() {
            return Ok(());
        }
        let kept = self.kept.clone();
        let store = self.store()?;
        let mut now = HashMap::new();
        for intent in store.view().uploads()? {
            if let Edit::AddAttachment { path, .. } = intent.edit
                && kept.has(&path)
            {
                now.insert(intent.id, path);
            }
        }
        let needed: HashSet<_> = now.values().cloned().collect();
        let before = std::mem::replace(&mut self.uploads, now);
        for (edit, path) in before {
            if self.uploads.contains_key(&edit) || needed.contains(&path) {
                continue;
            }
            match self.store()?.view().intent(edit) {
                Ok(intent) if intent.state == IntentState::Acknowledged => {}
                Ok(_) | Err(StoreError::NotFound) => continue,
                Err(error) => return Err(error),
            }
            if let Err(error) = kept.release(&path) {
                tracing::warn!(kind = ?error.kind(), "a pasted file could not be deleted");
            }
        }
        Ok(())
    }

    fn sweep(&self, needed: &HashSet<PathBuf>) {
        if let Err(error) = self.kept.sweep(needed) {
            tracing::warn!(kind = ?error.kind(), "old pasted files could not be deleted");
        }
    }
}

/// Asks the thread for something that the user waits for.
pub(crate) fn write(queue: &Queue<Command>, work: Work) {
    queue.add(Lane::First, Command::Write(work));
}

/// Names the error for the log. Its text could contain something the user wrote.
fn kind(error: &StoreError) -> &'static str {
    match error {
        StoreError::Sqlite(_) => "the database failed",
        StoreError::Json(_) | StoreError::Damaged(_) => "stored data cannot be read",
        StoreError::Io(_) => "a file operation failed",
        StoreError::TooNew { .. } => "the data is from a newer version",
        StoreError::WrongState { .. } => "an edit was in an unexpected state",
        StoreError::NotFound | StoreError::Invalid(_) | StoreError::Poisoned => {
            "a write was not allowed"
        }
    }
}
