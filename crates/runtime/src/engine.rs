//! The door to the sync engine.
//!
//! The engine decides, the runtime does. It never waits: it gets one input, writes to the store,
//! and says what to send and when to wake it. The writer thread owns both and carries that out.

use std::fmt;

use api::{NetError, Reply, Request};
use jiff::Timestamp;
use model::{Scope, SyncPhase, SyncStatus, TaskId};
use store::{ChangeSet, RequestNo, Store, StoreError};
use sync::Activity;

/// Something that happened.
#[derive(Debug)]
pub(crate) enum Input {
    /// The first input. The store is open and there is a client.
    Start,
    /// The time that the engine asked for has come.
    Wake,
    /// The user made, took back or decided about edits, or chose other spaces.
    Edited,
    /// What is on screen. Nothing means that nobody is looking.
    Viewing(Option<Scope>, Option<TaskId>),
    /// The user wants fresh data now.
    SyncNow,
    /// The network came or went, as far as the system knows.
    Network(bool),
    /// The computer is about to sleep: nothing more should be sent.
    Asleep,
    /// It is back, or the clock was set. All requests that were on their way were answered with
    /// an error before this.
    Awake,
    Answer(RequestNo, Box<Result<Reply, NetError>>),
}

/// What to do after an input.
#[derive(Debug)]
pub(crate) struct Step {
    /// To send now, in any order. Each gets exactly one [`Input::Answer`].
    pub send: Vec<(RequestNo, Request)>,
    /// What the writes of this step changed, in their order.
    pub changes: Vec<ChangeSet>,
    /// When to wake it if nothing happens before.
    pub wake_at: Option<Timestamp>,
    pub phase: SyncPhase,
    pub last_success: Option<Timestamp>,
}

/// After an error or a panic an engine is not used again. A new one starts on a store that was
/// opened anew, which turns edits that were on their way into uncertain ones.
pub(crate) trait Engine: Send {
    fn step(&mut self, store: &mut Store, now: Timestamp, input: Input)
    -> Result<Step, StoreError>;
}

/// Makes a new engine whenever one is needed.
pub(crate) struct Maker(Box<dyn Fn() -> Box<dyn Engine> + Send>);

impl Maker {
    pub(crate) fn new<E: Engine + 'static>(make: impl Fn() -> E + Send + 'static) -> Self {
        Self(Box::new(move || Box::new(make())))
    }

    pub(crate) fn make(&self) -> Box<dyn Engine> {
        (self.0)()
    }
}

impl fmt::Debug for Maker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Maker")
    }
}

/// Set to `true` together with a new choice of spaces, until the engine has acted on it. It may
/// not be there when the user chooses.
pub(crate) const SPACES_CHOSEN: &str = "runtime/spaces-chosen";

/// The engine of `sync`.
#[derive(Debug)]
pub(crate) struct Syncing {
    engine: Option<sync::Engine>,
    status: SyncStatus,
    is_viewed: bool,
}

impl Syncing {
    pub(crate) fn new() -> Self {
        let phase = SyncPhase::Syncing { done: 0, total: None };
        Self {
            engine: None,
            status: SyncStatus { phase, last_success: None, pending: 0 },
            is_viewed: false,
        }
    }

    fn activity(&self) -> Activity {
        if self.is_viewed { Activity::Active } else { Activity::Idle }
    }
}

impl Engine for Syncing {
    fn step(
        &mut self,
        store: &mut Store,
        now: Timestamp,
        input: Input,
    ) -> Result<Step, StoreError> {
        let mut inputs = Vec::new();
        match input {
            Input::Start | Input::Edited => {
                if store.view().load_local(SPACES_CHOSEN)?.as_deref() == Some("true") {
                    let chosen = store.view().catalog()?.synced.clone();
                    inputs.push(sync::Input::SetSynced(chosen));
                }
                inputs.push(sync::Input::Tick);
            }
            Input::Wake => inputs.push(sync::Input::Tick),
            Input::Viewing(scope, task) => {
                self.is_viewed = scope.is_some() || task.is_some();
                inputs.push(sync::Input::Activity(self.activity()));
                inputs.push(sync::Input::Viewing { scope, task });
            }
            Input::SyncNow => inputs.push(sync::Input::SyncNow),
            Input::Network(is_there) => inputs.push(sync::Input::Network(is_there)),
            Input::Asleep => inputs.push(sync::Input::Activity(Activity::Suspended)),
            Input::Awake => {
                inputs.push(sync::Input::Activity(self.activity()));
                // Whatever was learned about the network before the sleep is out of date.
                inputs.push(sync::Input::Network(true));
                inputs.push(sync::Input::SyncNow);
            }
            Input::Answer(no, result) => inputs.push(sync::Input::Reply(no, *result)),
        }
        let engine = match &mut self.engine {
            Some(engine) => engine,
            // The seed only spreads out retries.
            empty => {
                let seed = now.as_microsecond().unsigned_abs();
                empty.insert(sync::Engine::new(store, sync::Options::new(seed), now)?)
            }
        };
        let (mut send, mut changes, mut wake_at) = (Vec::new(), Vec::new(), None);
        for input in inputs {
            let is_choice = matches!(input, sync::Input::SetSynced(_));
            let output = engine.step(store, input, now)?;
            send.extend(output.start.into_iter().map(|start| (start.no, start.request)));
            changes.push(output.changes);
            wake_at = output.wake_at;
            self.status = output.status.unwrap_or_else(|| self.status.clone());
            if is_choice {
                store.write(|tx| tx.save_local(SPACES_CHOSEN, "false"))?;
            }
        }
        let SyncStatus { phase, last_success, .. } = self.status.clone();
        Ok(Step { send, changes, wake_at, phase, last_success })
    }
}
