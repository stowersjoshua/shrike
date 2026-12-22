use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::time::Duration;

use api::{ErrorCode, Id, NetError, Reply, Request};
use jiff::Timestamp;

use crate::cascade::Cascade;
use crate::lag::{Hidden, Version};
use crate::log::{Call, Entry};
use crate::read::Reader;
use crate::write::Writer;
use crate::{Fault, Faults, Log, Outside, Quirks, Rng, SmallWorld, World, WorldSpec};

/// How long a client waits before it gives up on an answer.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A fake Wrike with one account. See the [crate documentation](crate).
#[derive(Clone, Debug)]
pub struct Sim {
    world: World,
    now: Timestamp,
    seed: u64,
    quirks: Quirks,
    faults: Faults,
    log: Log,
    /// The number of the last request.
    requests: u64,
    /// When recent requests arrived, for the rate limit.
    recent: VecDeque<Timestamp>,
    late: Vec<Late>,
    follows: VecDeque<Follow>,
    hidden: Hidden,
}

/// A write that takes effect some time after the client gave up on it.
#[derive(Clone, Debug)]
struct Late {
    at: Timestamp,
    no: u64,
    request: Request,
    body: Option<Vec<u8>>,
}

/// What Wrike does by itself some time after a move.
#[derive(Clone, Debug)]
struct Follow {
    at: Timestamp,
    no: u64,
    by: Id,
    cascades: Vec<Cascade>,
}

/// What came back, and after how much time.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    pub result: Result<Reply, NetError>,
    /// The simulator does not wait. A test that cares about slow answers delivers the result only
    /// after advancing the clock by this much. A write has taken effect at the start of it.
    pub took: Duration,
}

/// Where uploads are read from and downloads are written to.
pub trait Files {
    fn read(&mut self, path: &Path) -> io::Result<Vec<u8>>;
    /// The file must appear only when it is complete.
    fn save(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()>;
}

/// The real file system.
#[derive(Clone, Copy, Debug, Default)]
pub struct Disk;

impl Files for Disk {
    fn read(&mut self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn save(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut unfinished = path.as_os_str().to_owned();
        unfinished.push(".part");
        std::fs::write(&unfinished, bytes)?;
        std::fs::rename(&unfinished, path)
    }
}

impl Sim {
    /// The seed decides the order of by-id answers and which faults happen by chance.
    pub fn new(world: World, seed: u64) -> Self {
        Self {
            now: world.start(),
            world,
            seed,
            quirks: Quirks::default(),
            faults: Faults::new(seed),
            log: Log::default(),
            requests: 0,
            recent: VecDeque::new(),
            late: Vec::new(),
            follows: VecDeque::new(),
            hidden: Hidden::new(),
        }
    }

    /// The hand-written world, for tests that people read.
    pub fn small() -> (Self, SmallWorld) {
        let (world, ids) = World::small();
        (Self::new(world, 0), ids)
    }

    /// A generated world with this many tasks.
    pub fn generated(seed: u64, tasks: usize) -> Self {
        Self::new(World::generate(&WorldSpec::new(seed, tasks)), seed)
    }

    /// The same, but many tasks are in no space.
    pub fn scattered(seed: u64, tasks: usize) -> Self {
        let spec = WorldSpec { is_scattered: true, ..WorldSpec::new(seed, tasks) };
        Self::new(World::generate(&spec), seed)
    }

    pub fn with_quirks(mut self, quirks: Quirks) -> Self {
        self.quirks = quirks;
        self
    }

    /// Answers one request of the client under test. Uploads and downloads use the real file
    /// system.
    ///
    /// Every request has its full effect before the next one starts. To let a fault or a slow
    /// answer take its time, use [`Sim::exchange`].
    pub fn handle(&mut self, request: &Request) -> Result<Reply, NetError> {
        self.exchange(request, &mut Disk).result
    }

    /// Like [`Sim::handle`], but tells how long it took and lets the caller choose where files
    /// are.
    pub fn exchange(&mut self, request: &Request, files: &mut dyn Files) -> Answer {
        self.requests += 1;
        let no = self.requests;
        let fault = self.faults.pick(no, is_write(request));
        let result = self.answer(no, request, fault, files);
        self.log.push(Entry {
            no,
            at: self.now,
            by: self.world.me().clone(),
            call: Call::Client(request.clone()),
            fault,
            result: result.as_ref().map(|_| ()).map_err(Clone::clone),
        });
        let took = match (fault, &result) {
            (Some(Fault::Slow(time)), _) => time,
            (_, Err(NetError::Ambiguous { .. })) => TIMEOUT,
            (_, Err(NetError::NotSent { .. } | NetError::Invalid { .. })) => Duration::ZERO,
            _ => self.quirks.answer_time,
        };
        Answer { result, took }
    }

    fn answer(
        &mut self,
        no: u64,
        request: &Request,
        fault: Option<Fault>,
        files: &mut dyn Files,
    ) -> Result<Reply, NetError> {
        let lost = || NetError::Ambiguous { reason: "the connection was lost".into() };
        let error = |code, error: Option<ErrorCode>, retry_after| NetError::Status {
            code,
            description: if error.is_some() { "Something went wrong" } else { "Bad gateway" }
                .into(),
            error,
            retry_after,
        };
        let body = match request {
            Request::UploadAttachment { source, .. } => {
                Some(files.read(source).map_err(|error| NetError::Invalid {
                    reason: format!("the file cannot be read: {error}"),
                })?)
            }
            _ => None,
        };
        match fault {
            Some(Fault::NotSent) => {
                return Err(NetError::NotSent { reason: "the network is unreachable".into() });
            }
            Some(Fault::RequestLost) => return Err(lost()),
            Some(Fault::AppliedLate(delay)) => {
                if is_write(request) {
                    let at = self.now.checked_add(delay).unwrap_or(self.now);
                    self.late.push(Late { at, no, request: request.clone(), body });
                }
                return Err(lost());
            }
            _ => {}
        }
        self.check_rate()?;
        let unwell = match fault {
            Some(Fault::TooManyRequests { retry_after }) => {
                return Err(error(429, Some(ErrorCode::TooManyRequests), retry_after));
            }
            Some(Fault::Unauthorized) => {
                return Err(error(401, Some(ErrorCode::NotAuthorized), None));
            }
            Some(Fault::ServerError { code, applied }) => {
                Some((applied, error(code, Some(ErrorCode::ServerError), None)))
            }
            Some(Fault::HtmlPage { code, applied }) => Some((applied, error(code, None, None))),
            Some(Fault::AnswerLost) => Some((true, lost())),
            _ => None,
        };
        if let Some((false, error)) = unwell {
            return Err(error);
        }
        let hide = match fault {
            Some(Fault::HiddenFromLists(time)) => time,
            _ => Duration::ZERO,
        };
        let me = self.world.me().clone();
        let (reply, download) = self.perform(no, me, request, body, hide)?;
        if let Some((_, error)) = unwell {
            return Err(error);
        }
        if let (Some(bytes), Request::DownloadAttachment { save_to, .. })
        | (Some(bytes), Request::DownloadPreview { save_to, .. }) = (download, request)
        {
            files.save(save_to, &bytes).map_err(|error| NetError::Ambiguous {
                reason: format!("the file cannot be written: {error}"),
            })?;
        }
        Ok(reply)
    }

    fn check_rate(&mut self) -> Result<(), NetError> {
        let Some(limit) = self.quirks.rate_limit else { return Ok(()) };
        let expired = |at: &Timestamp| at.checked_add(limit.per).is_ok_and(|end| end <= self.now);
        while self.recent.front().is_some_and(expired) {
            self.recent.pop_front();
        }
        if self.recent.len() >= limit.requests {
            return Err(NetError::Status {
                code: 429,
                error: Some(ErrorCode::TooManyRequests),
                description: "Too many requests".into(),
                retry_after: None,
            });
        }
        self.recent.push_back(self.now);
        Ok(())
    }

    /// Reads or writes as somebody, without faults.
    pub(crate) fn perform(
        &mut self,
        no: u64,
        by: Id,
        request: &Request,
        body: Option<Vec<u8>>,
        hide: Duration,
    ) -> Result<(Reply, Option<Vec<u8>>), NetError> {
        let is_client = by == *self.world.me();
        if is_write(request) {
            let reply = self.change(no, by, hide, |writer| writer.apply(request, body))?;
            return Ok((reply, None));
        }
        let mut reader = Reader {
            world: &self.world,
            quirks: &self.quirks,
            hidden: &self.hidden,
            now: self.now,
            rng: Rng::stream(self.seed, no),
            sees_all: !is_client,
        };
        reader.answer(request)
    }

    /// Changes the world as somebody and logs the effects.
    pub(crate) fn change<T>(
        &mut self,
        no: u64,
        by: Id,
        hide: Duration,
        change: impl FnOnce(&mut Writer<'_>) -> Result<T, NetError>,
    ) -> Result<T, NetError> {
        let is_client = by == *self.world.me();
        let actor = by.clone();
        let mut writer = Writer::new(&mut self.world, &self.quirks, self.now, by);
        writer.may_all = !is_client;
        let result = change(&mut writer);
        let done = writer.finish(no, is_client);
        self.log.push_effects(done.effects);
        if !done.cascades.is_empty() {
            let at = self.now.checked_add(self.quirks.cascade_delay).unwrap_or(self.now);
            self.follows.push_back(Follow { at, no, by: actor, cascades: done.cascades });
        }
        let later = |delay| self.now.checked_add(delay).unwrap_or(self.now);
        let in_lists = later(hide.max(self.quirks.list_delay));
        let by_id = later(self.quirks.read_delay);
        if in_lists.max(by_id) > self.now {
            for (id, row) in done.old_tasks {
                self.hidden.entry(id).or_default().push(Version { in_lists, by_id, row });
            }
        }
        result
    }

    /// Another user, who works on the same data between two requests of the client. Not affected
    /// by faults, permissions and the rate limit.
    pub fn outside(&mut self) -> Outside<'_> {
        Outside::new(self)
    }

    /// What goes wrong from now on.
    pub fn faults(&mut self) -> &mut Faults {
        &mut self.faults
    }

    pub fn quirks(&mut self) -> &mut Quirks {
        &mut self.quirks
    }

    /// The truth on the server.
    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn log(&self) -> &Log {
        &self.log
    }

    /// Forgets the log so far. The numbers of the requests go on.
    pub fn clear_log(&mut self) {
        self.log.clear();
    }

    /// The number of requests so far, which is also the [`Entry::no`] of the last one.
    pub fn requests(&self) -> u64 {
        self.requests
    }

    /// The time on the server. Wrike tells only whole seconds.
    pub fn now(&self) -> Timestamp {
        self.now
    }

    /// Lets time pass. Writes that were delayed take effect on the way.
    pub fn advance(&mut self, by: Duration) {
        self.advance_to(self.now.checked_add(by).unwrap_or(self.now));
    }

    /// Lets time pass until then. Does nothing if that is in the past.
    pub fn advance_to(&mut self, then: Timestamp) {
        while let Some(next) = self
            .late
            .iter()
            .enumerate()
            .filter(|(_, late)| late.at <= then)
            .min_by_key(|(place, late)| (late.at, *place))
            .map(|(place, _)| place)
        {
            let late = self.late.remove(next);
            self.follow_until(late.at);
            self.now = self.now.max(late.at);
            let me = self.world.me().clone();
            // If it is refused now, nobody is there to hear it.
            let _ = self.perform(late.no, me, &late.request, late.body, Duration::ZERO);
        }
        self.follow_until(then);
        self.now = self.now.max(then);
        let now = self.now;
        self.hidden.retain(|_, versions| {
            versions.retain(|version| version.in_lists.max(version.by_id) > now);
            !versions.is_empty()
        });
    }

    /// Moves the tasks after those that have moved.
    fn follow_until(&mut self, then: Timestamp) {
        while let Some(next) = self.follows.pop_front_if(|next| next.at <= then) {
            self.now = self.now.max(next.at);
            // Nothing in it can fail.
            let _ = self.change(next.no, next.by, Duration::ZERO, |writer| {
                next.cascades.iter().for_each(|cascade| writer.cascade(cascade));
                Ok(())
            });
        }
    }

    /// Whether everything that was asked for has happened and all answers show it.
    pub fn is_settled(&self) -> bool {
        self.late.is_empty() && self.follows.is_empty() && self.hidden.is_empty()
    }

    pub(crate) fn push_entry(&mut self, by: Id, call: Call, result: Result<(), NetError>) {
        let (no, at) = (self.requests, self.now);
        self.log.push(Entry { no, at, by, call, fault: None, result });
    }
}

/// Whether a request changes something on the server.
pub(crate) fn is_write(request: &Request) -> bool {
    matches!(
        request,
        Request::CreateTask { .. }
            | Request::UpdateTask { .. }
            | Request::UpdateTasks { .. }
            | Request::DeleteTask { .. }
            | Request::CreateDependency { .. }
            | Request::UpdateDependency { .. }
            | Request::DeleteDependency { .. }
            | Request::CreateComment { .. }
            | Request::UpdateComment { .. }
            | Request::DeleteComment { .. }
            | Request::UploadAttachment { .. }
            | Request::DeleteAttachment { .. }
            | Request::CreateTimelog { .. }
            | Request::UpdateTimelog { .. }
            | Request::DeleteTimelog { .. }
    )
}
