//! Sends requests and brings back the answers, a few at a time and without waiting for any.

use std::collections::HashMap;
use std::sync::Arc;

use api::{Client, NetError, Reply};
use store::RequestNo;
use sync::{Priority, Start};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use crate::queue::{Lane, Queue};
use crate::writer::Command;

#[derive(Debug)]
pub(crate) struct Carrier {
    tokio: Handle,
    queue: Arc<Queue<Command>>,
    /// Answers to requests of an earlier engine have an older number and are ignored.
    epoch: u64,
    flying: HashMap<RequestNo, (Priority, AbortHandle)>,
}

impl Carrier {
    pub(crate) fn new(tokio: Handle, queue: Arc<Queue<Command>>) -> Self {
        Self { tokio, queue, epoch: 0, flying: HashMap::new() }
    }

    /// Without a client, the answer is that nothing was sent. The engine waits for one.
    pub(crate) fn send(&mut self, client: Option<Client>, start: Start) {
        let Start { no, request, priority } = start;
        let work = self.tokio.spawn(async move {
            match client {
                Some(client) => client.send(&request).await,
                None => Err(NetError::NotSent { reason: "no client could be made".to_owned() }),
            }
        });
        self.flying.insert(no, (priority, work.abort_handle()));
        let (queue, epoch) = (self.queue.clone(), self.epoch);
        self.tokio.spawn(async move {
            // A panic in there says as little about the outcome as a lost connection.
            let result = work.await.unwrap_or_else(|_| Err(lost("the request was given up")));
            queue.add(Lane::Rest, Command::Answer { epoch, no, result: Box::new(result) });
        });
    }

    /// Whether something is on its way that matters now. What the engine loads in the background
    /// can go on for hours.
    pub(crate) fn is_busy(&self) -> bool {
        self.flying.values().any(|(priority, _)| *priority != Priority::Background)
    }

    /// Whether the engine still waits for this answer.
    pub(crate) fn landed(&mut self, epoch: u64, no: RequestNo) -> bool {
        epoch == self.epoch && self.flying.remove(&no).is_some()
    }

    /// Gives up on everything that is on its way, and returns what that was. The connections are
    /// dead, and finding that out by waiting would take a minute.
    pub(crate) fn recall(&mut self) -> Vec<RequestNo> {
        let mut numbers: Vec<_> = self.flying.keys().copied().collect();
        numbers.sort_unstable();
        self.flying.drain().for_each(|(_, (_, work))| work.abort());
        numbers
    }

    /// Forgets everything, because the engine that asked is gone.
    pub(crate) fn reset(&mut self) {
        self.recall();
        self.epoch += 1;
    }
}

impl Drop for Carrier {
    fn drop(&mut self) {
        self.recall();
    }
}

/// The answer to a request that was given up. Nobody knows whether it arrived.
pub(crate) fn lost(reason: &str) -> NetError {
    NetError::Ambiguous { reason: reason.to_owned() }
}

pub(crate) type Outcome = Result<Reply, NetError>;
