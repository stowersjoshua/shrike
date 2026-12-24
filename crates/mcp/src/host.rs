//! What the application holds: the agents, the questions to the user, and the way to the backend.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_channel::{Receiver, Sender};
use jiff::civil::Weekday;
use jiff::{Timestamp, ZonedDateTime};
use model::{Backend, BackendError, Reply};
use serde::de::DeserializeOwned;
use tokio::sync::OwnedMutexGuard;

use crate::access::Access;
use crate::book::{self, Change, ChangeId, Changes, Client, ClientId, Clients, Key};
use crate::listen::Listening;

/// How often it is written down that an agent was here.
const NOTE_USE_AFTER: i64 = 60;
/// Requests whose outcome can still be asked for.
const REQUESTS: usize = 100;

/// What this crate cannot know by itself.
#[derive(Clone)]
pub struct Surroundings {
    /// The time and the time zone.
    pub now: Arc<dyn Fn() -> ZonedDateTime + Send + Sync>,
    /// Where weeks begin.
    pub first_weekday: Weekday,
    /// Every key is made of this instead of random bytes. For pictures.
    pub fixed_key: Option<[u8; 32]>,
}

impl fmt::Debug for Surroundings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Surroundings")
            .field("first_weekday", &self.first_weekday)
            .finish_non_exhaustive()
    }
}

/// Something that an agent wants to do and the user has to allow. Dropping it means no.
#[derive(Clone, Debug)]
pub struct Question {
    /// The name of the agent.
    pub by: String,
    /// Such as "Set the status of 3 tasks".
    pub label: String,
    /// What exactly, a line for each part. There can be hundreds.
    pub details: Vec<String>,
    answer: Sender<bool>,
}

impl Question {
    pub(crate) fn new(by: String, label: String, details: Vec<String>) -> (Self, Receiver<bool>) {
        let (answer, answered) = async_channel::bounded(1);
        (Self { by, label, details, answer }, answered)
    }

    /// Only the first answer counts.
    pub fn answer(&self, is_allowed: bool) {
        // It fails if nobody waits any more, and then nothing happens, which is right.
        let _told = self.answer.try_send(is_allowed);
    }

    /// Whether the answer no longer matters.
    pub fn is_over(&self) -> bool {
        self.answer.is_closed()
    }

    /// Waits until the answer no longer matters, because it was given, or because the agent has
    /// given up.
    pub fn over(&self) -> impl Future<Output = ()> + use<> {
        let answer = self.answer.clone();
        async move { answer.closed().await }
    }
}

/// Whether the list of agents is known. As long as it is not, nobody has access.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Loaded {
    #[default]
    NotYet,
    Yes,
    /// There is one, but it makes no sense. Adding an agent begins a new one.
    Unreadable,
}

/// The outcome of a request that had to wait for the user.
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub client: ClientId,
    /// Where the agent was allowed to look and to change something; see [`Access::reach`].
    pub reach: String,
    /// `None` while nobody has answered.
    pub outcome: Option<Result<String, String>>,
}

#[derive(Default)]
struct State {
    loaded: Loaded,
    is_paused: bool,
    has_ended: bool,
    clients: Clients,
    changes: Changes,
    requests: BTreeMap<u64, Request>,
    listening: Option<Listening>,
    told: Vec<Sender<()>>,
}

/// Lets agents in. Clones are the same thing.
#[derive(Clone)]
pub struct Host(Arc<Inner>);

struct Inner {
    backend: Arc<dyn Backend>,
    around: Surroundings,
    state: Mutex<State>,
    /// One change after the other, so that two together cannot pass a limit that each one keeps.
    writing: Arc<tokio::sync::Mutex<()>>,
    ask: Sender<Question>,
    asked: Receiver<Question>,
}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host").finish_non_exhaustive()
    }
}

/// What a connection has shown to get in.
#[derive(Clone, Debug)]
pub(crate) struct Pass {
    client: ClientId,
    hash: String,
}

impl Host {
    /// Nobody has access before [`load`](Self::load), and nobody can connect before
    /// [`listen`](Self::listen).
    pub fn new(backend: Arc<dyn Backend>, around: Surroundings) -> Self {
        let (ask, asked) = async_channel::unbounded();
        Self(Arc::new(Inner {
            backend,
            around,
            state: Mutex::default(),
            writing: Arc::default(),
            ask,
            asked,
        }))
    }

    /// Reads who has access.
    pub fn load(&self) -> Reply<()> {
        let this = self.clone();
        let clients = self.0.backend.load_local(book::CLIENTS.to_owned());
        let changes = self.0.backend.load_local(book::CHANGES.to_owned());
        Box::pin(async move {
            let (clients, changes) = (clients.await?, changes.await?);
            let mut state = this.state();
            match read(clients) {
                Some(clients) => {
                    state.clients = clients;
                    state.loaded = Loaded::Yes;
                }
                None => {
                    tracing::warn!("the list of agents is not readable, so nobody has access");
                    state.loaded = Loaded::Unreadable;
                }
            }
            // Without it nothing can be taken back, but that is no reason to lock anybody out.
            state.changes = read(changes).unwrap_or_default();
            drop(state);
            this.tell();
            Ok(())
        })
    }

    pub fn loaded(&self) -> Loaded {
        self.state().loaded
    }

    /// In the order in which they were added.
    pub fn clients(&self) -> Vec<Client> {
        self.state().clients.list.clone()
    }

    /// Adds an agent. The key is not kept, so this is the only time to show it.
    pub fn add(&self, name: &str, access: Access) -> Reply<(ClientId, Key)> {
        let key = match self.new_key(name) {
            Ok(key) => key,
            Err(error) => return Box::pin(std::future::ready(Err(error))),
        };
        let now = self.now().timestamp();
        let mut state = self.state();
        state.loaded = Loaded::Yes;
        let id = state.clients.add(name, access, &key, now);
        let saved = self.save_clients(&state);
        drop(state);
        self.tell();
        let this = self.clone();
        Box::pin(async move {
            if let Err(error) = saved.await {
                // Nobody will ever see its key.
                this.state().clients.list.retain(|client| client.id != id);
                this.tell();
                return Err(error);
            }
            Ok((id, key))
        })
    }

    fn new_key(&self, name: &str) -> Result<Key, BackendError> {
        if self.loaded() == Loaded::NotYet {
            let why = "the list of agents is not loaded yet";
            return Err(BackendError::Storage(why.to_owned()));
        }
        if name.trim().is_empty() {
            return Err(BackendError::Invalid("Give the agent a name.".to_owned()));
        }
        match self.0.around.fixed_key {
            Some(bytes) => Ok(Key::from_random(bytes)),
            None => Key::random(),
        }
    }

    /// Changes the name or what it may do. This counts from the next call on.
    pub fn change(&self, id: ClientId, change: impl FnOnce(&mut Client)) -> Reply<()> {
        let mut state = self.state();
        let Some(client) = state.clients.get_mut(id) else {
            return Box::pin(std::future::ready(Err(BackendError::NotFound)));
        };
        change(client);
        client.id = id;
        let saved = self.save_clients(&state);
        drop(state);
        self.tell();
        saved
    }

    /// Gives the agent another key. The one before no longer works.
    pub fn renew(&self, id: ClientId) -> Reply<Key> {
        let key = match self.new_key("agent") {
            Ok(key) => key,
            Err(error) => return Box::pin(std::future::ready(Err(error))),
        };
        let hash = book::hash(key.text());
        let mut before = String::new();
        let saved =
            self.change(id, |client| before = std::mem::replace(&mut client.hash, hash.clone()));
        let this = self.clone();
        Box::pin(async move {
            if let Err(error) = saved.await {
                // Nobody will ever see the new key, so the old one has to go on working.
                if let Some(client) = this.state().clients.get_mut(id)
                    && client.hash == hash
                {
                    client.hash = before;
                }
                this.tell();
                return Err(error);
            }
            Ok(key)
        })
    }

    /// It has no access from now on. What it has changed stays in the list.
    pub fn remove(&self, id: ClientId) -> Reply<()> {
        let mut state = self.state();
        state.clients.list.retain(|client| client.id != id);
        let saved = self.save_clients(&state);
        drop(state);
        self.tell();
        saved
    }

    /// What agents have changed, latest first.
    pub fn changes(&self) -> Vec<Change> {
        self.state().changes.list.iter().rev().cloned().collect()
    }

    /// Takes a change back as a whole, for the user.
    pub fn take_back(&self, id: ChangeId) -> Reply<()> {
        let this = self.clone();
        Box::pin(async move {
            let _turn = this.writing().await;
            this.revert(id).await
        })
    }

    /// The caller has the turn from [`Self::writing`].
    pub(crate) async fn revert(&self, id: ChangeId) -> Result<(), BackendError> {
        let change = self.state().changes.get(id).cloned().ok_or(BackendError::NotFound)?;
        if change.is_taken_back {
            let why = "This change was already taken back.";
            return Err(BackendError::Invalid(why.to_owned()));
        }
        self.0.backend.undo(change.undo).await?;
        let saved = {
            let mut state = self.state();
            if let Some(change) = state.changes.list.iter_mut().find(|change| change.id == id) {
                change.is_taken_back = true;
            }
            self.save_changes(&state)
        };
        self.tell();
        if saved.await.is_err() {
            // It is taken back all the same.
            tracing::warn!("the list of what agents have changed could not be saved");
        }
        Ok(())
    }

    /// What the user has to decide. For whoever shows windows.
    pub fn questions(&self) -> Receiver<Question> {
        self.0.asked.clone()
    }

    pub(crate) fn ask(&self, question: Question) {
        // It has no limit and is never closed, because both ends are here.
        let _asked = self.0.ask.try_send(question);
    }

    /// Says when the agents, their rules or their changes are others.
    pub fn subscribe(&self) -> Receiver<()> {
        let (sender, receiver) = async_channel::bounded(1);
        self.state().told.push(sender);
        receiver
    }

    /// While it is paused, agents get no answers and change nothing. For signing out, where a late
    /// edit would be lost.
    pub fn set_paused(&self, is_paused: bool) {
        self.state().is_paused = is_paused;
    }

    /// Agents can connect here from now on, as long as there are any.
    pub fn listen(&self, at: std::path::PathBuf) -> std::io::Result<()> {
        let mut state = self.state();
        // Reading who has access may have taken longer than the window was open.
        if !state.has_ended {
            state.listening = Some(Listening::start(self.clone(), at)?);
        }
        Ok(())
    }

    /// Lets go of all agents. What was begun is on disk when this is over.
    pub async fn end(&self) {
        self.set_paused(true);
        self.state().has_ended = true;
        while let Ok(question) = self.0.asked.try_recv() {
            question.answer(false);
        }
        drop(self.writing().await);
        let listening = self.state().listening.take();
        if let Some(listening) = listening {
            listening.stop();
        }
    }

    pub(crate) fn backend(&self) -> &Arc<dyn Backend> {
        &self.0.backend
    }

    /// Waits until it is one's turn to change something.
    pub(crate) async fn writing(&self) -> OwnedMutexGuard<()> {
        self.0.writing.clone().lock_owned().await
    }

    pub(crate) fn now(&self) -> ZonedDateTime {
        (self.0.around.now)()
    }

    pub(crate) fn first_weekday(&self) -> Weekday {
        self.0.around.first_weekday
    }

    /// Whether anybody could connect at all.
    pub(crate) fn has_clients(&self) -> bool {
        self.state().clients.list.iter().any(|client| !client.is_paused)
    }

    /// Lets an agent in that has a key.
    pub(crate) fn enter(&self, key: &str) -> Result<Pass, String> {
        let hash = book::hash(key);
        let known = self.clients().into_iter().find(|client| client.hash == hash);
        let pass = Pass { client: known.ok_or(NO_KEY)?.id, hash };
        self.admit(&pass)?;
        Ok(pass)
    }

    /// Asked again with every call, because the user can change their mind at any time.
    pub(crate) fn admit(&self, pass: &Pass) -> Result<Client, String> {
        let mut client = self.look_up(pass)?;
        let now = self.now().timestamp();
        let is_new = |last: Timestamp| now.as_second() - last.as_second() >= NOTE_USE_AFTER;
        if client.last_used.is_none_or(is_new) {
            client.last_used = Some(now);
            // Nothing is lost if it cannot be saved.
            drop(self.change(client.id, |client| client.last_used = Some(now)));
        }
        Ok(client)
    }

    /// Who this is, without counting it as a visit.
    pub(crate) fn look_up(&self, pass: &Pass) -> Result<Client, String> {
        let state = self.state();
        if state.is_paused {
            return Err("Shrike is closing or signing out. Try again later.".to_owned());
        }
        let client = state.clients.get(pass.client).filter(|client| client.hash == pass.hash);
        match client {
            None => Err(NO_KEY.to_owned()),
            Some(client) if client.is_paused => Err(PAUSED.to_owned()),
            Some(client) => Ok(client.clone()),
        }
    }

    /// An agent as it is now, unless it is paused.
    pub(crate) fn client(&self, id: ClientId) -> Option<Client> {
        let state = self.state();
        let is_paused = state.is_paused;
        state.clients.get(id).filter(|client| !client.is_paused && !is_paused).cloned()
    }

    pub(crate) fn changes_of(&self, client: ClientId) -> Vec<Change> {
        let state = self.state();
        state.changes.list.iter().rev().filter(|change| change.client == client).cloned().collect()
    }

    /// How much an agent may still change within this hour.
    pub(crate) fn room(&self, client: &Client) -> Option<u32> {
        let now = self.now().timestamp();
        let done = self.state().changes.in_the_last_hour(client.id, now);
        client.access.per_hour.map(|limit| limit.saturating_sub(done))
    }

    /// Writes down what was done.
    pub(crate) async fn note(&self, change: Change) -> Result<ChangeId, BackendError> {
        let (id, saved) = {
            let mut state = self.state();
            (state.changes.add(change), self.save_changes(&state))
        };
        self.tell();
        saved.await.map(|()| id)
    }

    /// Remembers something that waits for the user, and gives it a number.
    pub(crate) fn add_request(&self, client: &Client) -> u64 {
        // Numbers from before a restart mean nothing now, so they must not come again.
        let first = u64::try_from(self.now().timestamp().as_second()).unwrap_or_default();
        let mut state = self.state();
        let id = state.requests.last_key_value().map_or(first, |(last, _)| last + 1);
        let request = Request { client: client.id, reach: client.access.reach(), outcome: None };
        state.requests.insert(id, request);
        while state.requests.len() > REQUESTS {
            state.requests.pop_first();
        }
        id
    }

    pub(crate) fn finish_request(&self, id: u64, outcome: Result<String, String>) {
        if let Some(request) = self.state().requests.get_mut(&id) {
            request.outcome = Some(outcome);
        }
    }

    pub(crate) fn request(&self, id: u64, client: ClientId) -> Option<Request> {
        self.state().requests.get(&id).filter(|request| request.client == client).cloned()
    }

    /// How many questions of this agent nobody has answered.
    pub(crate) fn open_requests(&self, client: ClientId) -> usize {
        let state = self.state();
        let open = |request: &&Request| request.client == client && request.outcome.is_none();
        state.requests.values().filter(open).count()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The backend stores in the order in which it is asked, so ask while the state is held.
    fn save_clients(&self, state: &State) -> Reply<()> {
        self.save(book::CLIENTS, serde_json::to_string(&state.clients))
    }

    fn save_changes(&self, state: &State) -> Reply<()> {
        self.save(book::CHANGES, serde_json::to_string(&state.changes))
    }

    fn save(&self, key: &str, text: Result<String, serde_json::Error>) -> Reply<()> {
        match text {
            Ok(text) => self.0.backend.save_local(key.to_owned(), text),
            Err(error) => {
                Box::pin(std::future::ready(Err(BackendError::Storage(error.to_string()))))
            }
        }
    }

    /// Makes everybody look again who has [subscribed](Self::subscribe). Snapshots are not kept
    /// here, but they are shown beside what is.
    pub fn tell(&self) {
        // A full one has been told and did not look yet.
        self.state().told.retain(|told| {
            !told.is_closed() && {
                let _told = told.try_send(());
                true
            }
        });
    }
}

const NO_KEY: &str = "Shrike does not know this key. Ask the user to add this agent in the \
                      preferences of Shrike, under Agents, and to use the key that is shown there.";
const PAUSED: &str = "The user has paused this agent in the preferences of Shrike. Do not try \
                      again until they say so.";

/// Nothing is an empty list. `None` for something that makes no sense.
fn read<T: DeserializeOwned + Default>(text: Option<String>) -> Option<T> {
    match text {
        Some(text) => serde_json::from_str(&text).ok(),
        None => Some(T::default()),
    }
}
