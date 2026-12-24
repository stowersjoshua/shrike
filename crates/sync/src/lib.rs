//! The engine that keeps the local data and Wrike the same.
//!
//! [`Engine`] is a deterministic state machine without threads, sockets, timers or clocks. The
//! caller tells it what happened and what time it is with [`Engine::step`], and gets back the
//! requests to start and when to call again. The same inputs always give the same outputs, so
//! every failure in a test can be repeated from its seed.
//!
//! # How to run it
//!
//! - Call `step` for every answer, for every change in the environment, after every write of the
//!   user's edits ([`store::Store::submit`], [`store::Store::undo`], [`store::Tx::resolve`]) and at
//!   [`Output::wake_at`]. [`Input::Tick`] fits when nothing else happened.
//! - Answer every started request exactly once. If nobody knows what became of it, answer with
//!   [`NetError::Ambiguous`].
//! - After an error, or to stop at any time, drop the engine and the store. Opening the store again
//!   and making a new engine continues where they were.
//! - Tell the time by two clocks, see [`Moment`]. The engine waits by the steady one, so nobody can
//!   hurry or stop it by setting the clock on the wall.
//!
//! # What it does
//!
//! It loads everything once, newest first, and what the user looks at before the rest. Then it
//! asks for changes, and from time to time compares all ids, because Wrike does not report
//! everything. Edits leave in the order they were made. Before one is sent, and whenever its
//! outcome is unknown, the engine reads what Wrike has, so nothing is sent twice and nobody's
//! change is overwritten without asking.
//!
//! Design: `docs/research/sync-engine.md` and `docs/adr/2026-12-21-sync-model.md`.

mod answers;
mod budget;
mod clock;
mod decide;
mod family;
mod folder_edits;
mod folder_looks;
mod folders;
mod job;
mod line;
mod links;
mod lost;
mod marks;
mod moves;
mod open;
mod plan;
mod push;
mod reads;
mod reference;
mod rng;
mod same;
mod scan;
mod status;
mod take;
mod timing;
mod translate;
mod walk;
mod watch;

pub use timing::HISTORY;

use std::collections::BTreeMap;

use api::{NetError, Reply, Request};
use jiff::Timestamp;
use model::{FolderId, Scope, SyncStatus, TaskId};
use store::{ChangeSet, RequestNo, Store, StoreError};

use budget::{Budget, Turn};
use job::{Flight, Flights, Job, Want, What};
use marks::Marks;
use rng::{Rng, backoff};
use status::merge;

pub use clock::Moment;

/// Milliseconds since the engine started. Never goes back, whatever the clock on the wall does.
type Ms = i64;
const SECOND: Ms = 1000;
const MINUTE: Ms = 60 * SECOND;
const HOUR: Ms = 60 * MINUTE;

/// If Wrike cannot show this many things, it is not because of the things.
const MANY_BAD: usize = 20;
/// An edit that failed is tried again within this time.
const LONGEST_WAIT: Ms = 2 * MINUTE;

type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Something the engine has to know.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// Time passed, or the store has new edits.
    Tick,
    /// The answer to a request from [`Output::start`]. Unknown numbers are ignored, so answers to
    /// an engine that is gone do no harm.
    Reply(RequestNo, std::result::Result<Reply, NetError>),
    /// What is on the screen. It is loaded first and refreshed more often.
    Viewing {
        scope: Option<Scope>,
        task: Option<TaskId>,
    },
    Activity(Activity),
    /// What the system says about the network. It can be wrong, so while it says "none" the engine
    /// still tries now and then.
    Network(bool),
    /// The user asks for a check of everything now.
    SyncNow,
    /// The spaces to keep. All others are left out and their tasks removed. Spaces that are created
    /// later are kept.
    SetSynced(Vec<FolderId>),
    /// There is a new token.
    SignedIn,
}

/// What the user is doing with the application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Active,
    /// The window is hidden or nobody has used it for a while.
    Idle,
    /// The computer is about to sleep. Nothing is started.
    Suspended,
}

/// Which request matters more. The caller does not have to do anything with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    /// An edit of the user, or a check that it needs.
    Write,
    /// Something on the screen.
    Visible,
    Normal,
    /// Can wait, but not for ever.
    Background,
}

/// A request to send now.
#[derive(Clone, Debug, PartialEq)]
pub struct Start {
    pub no: RequestNo,
    pub request: Request,
    pub priority: Priority,
}

/// What to do after a step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub start: Vec<Start>,
    /// Call again at this time, or earlier if something happens. `None` if there is nothing to
    /// wait for but answers and the user.
    pub wake_at: Option<Timestamp>,
    /// What changed in the store. Tell the views.
    pub changes: ChangeSet,
    /// The new state, if it is not what the last step said.
    pub status: Option<SyncStatus>,
}

/// Settings. Everything but the seed is only changed by tests.
#[derive(Clone, Debug)]
pub struct Options {
    /// Decides how retries are spread out.
    pub seed: u64,
    /// Rows per request for lists. At most 1000.
    pub page_size: u32,
    /// Tasks per request when descriptions are loaded too.
    pub text_page_size: u32,
    /// Checks in every step that what is remembered about edits is what the store has. This reads
    /// all of them.
    pub verify: bool,
}

impl Options {
    pub fn new(seed: u64) -> Self {
        let page_size = api::request::MAX_PAGE_SIZE;
        Self { seed, page_size, text_page_size: 200, verify: false }
    }
}

/// See the [crate documentation](crate).
#[derive(Debug)]
pub struct Engine {
    options: Options,
    rng: Rng,
    budget: Budget,
    clock: clock::Clock,
    now: Ms,
    /// What the clock on the wall says. Only for times that are stored or shown.
    wall: Timestamp,

    activity: Activity,
    scope: Option<Scope>,
    task: Option<TaskId>,
    network: Network,
    signed_out: bool,
    sign_ins: u32,

    flights: Flights,
    /// Requests that failed and wait before they are tried again.
    troubles: BTreeMap<Job, Setback>,
    /// Since when a request waits for its turn.
    waiting: BTreeMap<(Priority, Job), Ms>,

    marks: Marks,
    family: family::Family,
    saved: Marks,
    /// When something was last done.
    done: BTreeMap<What, Ms>,
    /// When the first request left of the last round of each list that was read to its end.
    rounds: BTreeMap<What, Ms>,
    /// When somebody last wanted something to be done again, and how long after the last time.
    wished_at: BTreeMap<(What, Ms), Ms>,
    last_success: Option<Timestamp>,
    /// The same in the engine's time.
    succeeded: Option<Ms>,

    walks: walk::Walks,
    folders: folders::Folders,
    reference: reference::Reference,
    scans: scan::Scans,
    reads: reads::Reads,
    open: open::Open,
    push: push::Push,

    /// The earliest time at which there is something to do.
    wake: Option<Ms>,
    changes: ChangeSet,
    status: Option<SyncStatus>,
}

#[derive(Clone, Debug, Default)]
struct Network {
    offline: bool,
    failures: u32,
    retry_at: Ms,
    /// Requests in a row that got lost.
    doubts: u32,
    /// Requests in a row without a clear answer.
    unclear: u32,
    /// When the last good answer came.
    well_at: Ms,
    /// When the last request left that got an answer.
    good_at: Ms,
}

/// A request that failed. It waits before it is tried again.
#[derive(Clone, Debug, Default)]
struct Setback {
    count: u32,
    not_before: Ms,
    /// What Wrike said, if it said anything.
    message: Option<String>,
    last: Ms,
    /// How often it failed although Wrike answered something else in between, and since when.
    alone: u32,
    alone_since: Ms,
}

impl Setback {
    fn again(&mut self, now: Ms, well_at: Ms, wait: Ms, message: Option<String>) {
        if self.count > 0 && well_at > self.last {
            if self.alone == 0 {
                self.alone_since = now;
            }
            self.alone += 1;
        }
        self.count += 1;
        self.last = now;
        self.not_before = now + wait;
        self.message = message;
    }

    /// Whether trying further makes no sense for an edit that waits for the answer. The user
    /// should know then.
    fn is_hopeless(&self) -> bool {
        self.alone >= 6 && self.last - self.alone_since >= 30 * MINUTE
    }
}

impl Engine {
    /// Continues from what the store knows. Edits that were on their way are checked first.
    pub fn new(store: &mut Store, options: Options, now: Moment) -> Result<Self> {
        let (mut marks, notes) = marks::load(&store.view())?;
        let saved = marks.clone();
        marks.forget_the_future(now.wall);
        let mut engine = Self {
            rng: Rng::new(options.seed),
            options,
            budget: Budget::new(),
            clock: clock::Clock::new(now),
            now: 0,
            wall: now.wall,
            activity: Activity::default(),
            scope: None,
            task: None,
            network: Network::default(),
            signed_out: false,
            sign_ins: 0,
            flights: Flights::new(),
            troubles: BTreeMap::new(),
            waiting: BTreeMap::new(),
            done: BTreeMap::new(),
            rounds: BTreeMap::new(),
            wished_at: BTreeMap::new(),
            last_success: marks.last_success,
            succeeded: None,
            walks: walk::Walks::default(),
            folders: folders::Folders::default(),
            reference: reference::Reference::default(),
            scans: scan::Scans::default(),
            reads: reads::Reads::default(),
            open: open::Open::default(),
            push: push::Push::new(notes),
            wake: None,
            changes: ChangeSet::default(),
            status: None,
            saved,
            marks,
            family: family::Family::load(&store.view())?,
        };
        for (what, at) in engine.marks.times.clone() {
            engine.done.insert(what, engine.ms_of(at));
        }
        engine.start_reads(store)?;
        engine.start_push(store)?;
        engine.release_edits(store, |wait| wait > LONGEST_WAIT)?;
        Ok(engine)
    }

    /// Takes in what happened and decides what to do next.
    ///
    /// Everything it decides is on disk before it returns, so the caller can start the requests
    /// at once.
    pub fn step(&mut self, store: &mut Store, input: Input, now: Moment) -> Result<Output> {
        self.advance(store, now)?;
        match input {
            Input::Tick => {}
            Input::Reply(no, result) => {
                if let Some(flight) = self.flights.remove(&no) {
                    self.push.is_stirred = true;
                    self.answered(store, no, &flight, result)?;
                }
            }
            Input::Viewing { scope, task } => self.view_changed(scope, task),
            Input::Activity(activity) => {
                if self.activity == Activity::Suspended && activity != Activity::Suspended {
                    // The network usually needs a moment, but the first try costs little.
                    self.network.retry_at = self.now;
                }
                self.activity = activity;
            }
            Input::Network(true) => {
                self.network.failures = 0;
                self.network.retry_at = self.now;
            }
            Input::Network(false) => {
                if !self.network.offline {
                    self.lost_network();
                }
            }
            Input::SyncNow => self.check_everything(),
            Input::SetSynced(spaces) => self.set_synced(store, &spaces)?,
            Input::SignedIn => {
                self.signed_out = false;
                self.sign_ins += 1;
                self.push.is_stirred = true;
                self.troubles.clear();
                self.folders.failures.clear();
                self.reads.bad.clear();
                self.forget_done(&[What::Changes, What::Bin, What::Reference]);
            }
        }
        let start = self.work(store)?;
        self.save(store)?;
        self.notice_edits(store)?;
        self.note_success(store)?;
        let status = self.current_status();
        let changed = self.status.as_ref() != Some(&status);
        self.status = Some(status.clone());
        Ok(Output {
            start,
            wake_at: self.wake.map(|at| self.time_of(at)),
            changes: std::mem::take(&mut self.changes),
            status: changed.then_some(status),
        })
    }

    /// Asks to be called at this time.
    fn wake_at(&mut self, at: Ms) {
        if at > self.now {
            self.wake = Some(self.wake.map_or(at, |wake| wake.min(at)));
        }
    }

    /// Runs one write and notes what it changed.
    fn write<R>(
        &mut self,
        store: &mut Store,
        f: impl FnOnce(&mut Self, &mut store::Tx<'_>) -> Result<R>,
    ) -> Result<R> {
        let (result, changes) = store.write(|tx| {
            let result = f(self, tx)?;
            self.save_marks(tx)?;
            Ok(result)
        })?;
        merge(&mut self.changes, changes);
        Ok(result)
    }

    /// Writes notes that no other write took along.
    fn save(&mut self, store: &mut Store) -> Result<()> {
        if self.has_unsaved_marks() { self.write(store, |_, _| Ok(())) } else { Ok(()) }
    }

    /// Decides about edits and starts as many requests as allowed.
    fn work(&mut self, store: &mut Store) -> Result<Vec<Start>> {
        self.wake = None;
        self.tidy(store)?;
        let writes = self.settle_edits(store)?;
        if self.activity == Activity::Suspended {
            self.wake = None;
            return Ok(Vec::new());
        }
        if self.signed_out {
            return Ok(Vec::new());
        }
        if self.network.offline {
            return self.look_for_network(store);
        }

        let mut wants: Vec<Want> = writes
            .into_iter()
            .map(|edits| Want { priority: Priority::Write, job: Job::Write(edits) })
            .collect();
        self.want_looks(&mut wants);
        self.want_reads(store, &mut wants)?;
        self.want_open(store, &mut wants)?;
        self.want_pull(store, &mut wants)?;
        let wants = self.in_order(wants);

        let mut start = Vec::new();
        for (since, want) in wants {
            let background =
                self.flights.values().filter(|f| f.priority == Priority::Background).count();
            let waited = self.now - since;
            match self.budget.turn(want.priority, waited, self.flights.len(), background) {
                Turn::Now => {}
                Turn::At(at) => {
                    self.wake_at(at);
                    break;
                }
                Turn::Full => continue,
            }
            let key = (want.priority, want.job.key());
            if let Some(started) = self.start(store, want)? {
                self.waiting.remove(&key);
                self.budget.spend();
                start.push(started);
            }
        }
        Ok(start)
    }

    /// Leaves out what is on its way or has to wait after a failure, and puts the most urgent
    /// requests first.
    fn in_order(&mut self, wants: Vec<Want>) -> Vec<(Ms, Want)> {
        let mut out = Vec::new();
        let mut waiting = BTreeMap::new();
        for want in wants {
            let key = want.job.key();
            let shares_key = matches!(key, Job::Tasks(_) | Job::Links(_));
            if !shares_key && self.flights.values().any(|flight| flight.job == key) {
                continue;
            }
            if let Some(trouble) = self.troubles.get(&key)
                && trouble.not_before > self.now
            {
                let at = trouble.not_before;
                self.wake_at(at);
                continue;
            }
            let key = (want.priority, key);
            let since = self.waiting.get(&key).copied().unwrap_or(self.now);
            waiting.insert(key, since);
            out.push((since, want));
        }
        self.waiting = waiting;
        let now = self.now;
        out.sort_by_key(|(since, want)| {
            (Budget::urgency(want.priority, now - since), want.priority, *since)
        });
        out
    }

    fn start(&mut self, store: &mut Store, want: Want) -> Result<Option<Start>> {
        let Want { priority, job } = want;
        let request = match &job {
            Job::Write(edits) => self.send_edits(store, edits)?,
            _ => self.request_for(store, &job)?,
        };
        let Some(request) = request else { return Ok(None) };
        let no = store.next_request();
        self.flights.insert(no, Flight { job, priority, at: self.now, sign_ins: self.sign_ins });
        Ok(Some(Start { no, request, priority }))
    }

    /// While there is no network, one small question at a time finds out when it is back.
    fn look_for_network(&mut self, store: &mut Store) -> Result<Vec<Start>> {
        if self.flights.values().any(|flight| flight.job == Job::Ping) {
            return Ok(Vec::new());
        }
        if self.now < self.network.retry_at {
            self.wake_at(self.network.retry_at);
            return Ok(Vec::new());
        }
        self.budget.spend();
        let want = Want { priority: Priority::Normal, job: Job::Ping };
        Ok(self.start(store, want)?.into_iter().collect())
    }

    fn lost_network(&mut self) {
        self.network.offline = true;
        self.network.failures += 1;
        let wait = backoff(&mut self.rng, self.network.failures, 2 * SECOND, 5 * MINUTE);
        self.network.retry_at = self.now + wait;
    }

    /// Waits before the same request is tried again.
    fn set_back(&mut self, job: &Job, message: Option<String>) {
        if *job == Job::CreatedFolders {
            self.search_failed();
        }
        let setback = self.troubles.entry(job.key()).or_default();
        let wait = backoff(&mut self.rng, setback.count + 1, 2 * SECOND, 5 * MINUTE);
        setback.again(self.now, self.network.well_at, wait, message);
    }

    /// Whether it is Wrike that has a problem now, and not a single thing that we ask for.
    fn is_wrike_ill(&self) -> bool {
        self.network.unclear >= 3 || self.reads.bad.len() >= MANY_BAD
    }
}
