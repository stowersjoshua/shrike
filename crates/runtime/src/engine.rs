//! The door to the sync engine.
//!
//! The engine decides, the runtime does. It never waits: it gets one input, writes to the store,
//! and says what to send and when to wake it. The writer thread owns both and carries that out.

use std::fmt;

use api::{NetError, Reply, Request};
use jiff::Timestamp;
use model::{Scope, SyncPhase, TaskId};
use store::{ChangeSet, RequestNo, Store, StoreError};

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
    #[cfg_attr(not(test), expect(dead_code, reason = "the engine that reads it is not here yet"))]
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

/// Stands where the engine of `sync` will be. Local data and edits work; nothing is sent.
#[derive(Debug, Default)]
pub(crate) struct Missing;

impl Engine for Missing {
    fn step(&mut self, _: &mut Store, _: Timestamp, _: Input) -> Result<Step, StoreError> {
        let message = "This version cannot sync yet. Your edits are kept on this computer.";
        Ok(Step {
            send: Vec::new(),
            changes: Vec::new(),
            wake_at: None,
            phase: SyncPhase::Failed { message: message.to_owned() },
            last_success: None,
        })
    }
}
