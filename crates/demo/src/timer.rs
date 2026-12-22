//! Runs things later, on one background thread that starts when it is first needed.

use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;

/// Jobs with the same delay run in the order they were added. Dropping the timer drops the jobs
/// that have not run yet.
#[derive(Default)]
pub(crate) struct Timer(OnceLock<Sender<(Instant, Job)>>);

impl Timer {
    pub(crate) fn after(&self, wait: Duration, job: impl FnOnce() + Send + 'static) {
        let queue = self.0.get_or_init(|| {
            let (sender, receiver) = channel();
            std::thread::spawn(move || run(&receiver));
            sender
        });
        // The thread lives as long as the sender, so this cannot fail.
        let _ = queue.send((Instant::now() + wait, Box::new(job)));
    }
}

struct Entry {
    due: Instant,
    number: u64,
    job: Job,
}

fn run(incoming: &Receiver<(Instant, Job)>) {
    let mut waiting: BinaryHeap<Entry> = BinaryHeap::new();
    let mut number = 0;
    loop {
        let now = Instant::now();
        if waiting.peek().is_some_and(|next| next.due <= now) {
            if let Some(next) = waiting.pop() {
                (next.job)();
            }
            continue;
        }
        let wait = waiting.peek().map_or(Duration::from_secs(3600), |next| next.due - now);
        match incoming.recv_timeout(wait) {
            Ok((due, job)) => {
                number += 1;
                waiting.push(Entry { due, number, job });
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

/// The heap gives the largest entry first, so "larger" means "due earlier".
impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.due, other.number).cmp(&(self.due, self.number))
    }
}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Entry {}
