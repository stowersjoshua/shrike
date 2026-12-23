//! Threads that answer the questions of views, each with its own connection to the database.

use std::any::Any;
use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use model::{BackendError, Reply};
use store::{Reader, StoreError};

use crate::answer;
use crate::queue::{Lane, Queue, Taken};

/// A long search and a detail pane should not hold up a view.
const THREADS: usize = 3;

type Job = Box<dyn FnOnce(Result<&Reader, BackendError>) + Send>;

#[derive(Clone)]
pub(crate) struct Readers {
    queue: Arc<Queue<Job>>,
}

impl fmt::Debug for Readers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Readers")
    }
}

impl Readers {
    /// The store must be open, so that the database exists in its present form.
    pub(crate) fn start(dir: &Path) -> io::Result<(Self, Vec<JoinHandle<()>>)> {
        let queue = Arc::new(Queue::default());
        let threads = (0..THREADS).map(|number| {
            let (queue, dir) = (queue.clone(), dir.to_owned());
            thread::Builder::new().name(format!("reader-{number}")).spawn(move || run(&queue, dir))
        });
        let threads = threads.collect::<io::Result<_>>()?;
        Ok((Self { queue }, threads))
    }

    pub(crate) fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Reader) -> Result<T, StoreError> + Send + 'static,
    ) -> Reply<T> {
        let (answer, reply) = answer::reply();
        let job: Job = Box::new(move |reader| {
            answer.give(reader.and_then(|reader| work(reader).map_err(BackendError::from)));
        });
        self.queue.add(Lane::First, job);
        reply
    }

    pub(crate) fn close(&self) {
        self.queue.abandon();
    }
}

fn run(queue: &Queue<Job>, dir: PathBuf) {
    let mut reader = None;
    while let Taken::Item(job) = queue.take(None) {
        if reader.is_none() {
            match Reader::open(&dir) {
                Ok(opened) => reader = Some(opened),
                Err(error) => {
                    job(Err(error.into()));
                    continue;
                }
            }
        }
        let Some(open) = &reader else { continue };
        if catch_unwind(AssertUnwindSafe(|| job(Ok(open)))).is_err() {
            // Whoever asked was told, because the answer was dropped. Nothing can be damaged, as
            // this only reads, but the connection may be in the middle of something.
            tracing::error!("a question of a view failed; its reader starts again");
            reader = None;
        }
    }
}

/// What to say about a thread that did not end well.
pub(crate) fn join(threads: Vec<JoinHandle<()>>) {
    for thread in threads {
        let ended: Result<(), Box<dyn Any + Send>> = thread.join();
        if ended.is_err() {
            tracing::error!("a background thread had stopped early");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_that_panics_is_answered_and_the_next_ones_too() {
        let dir = tempfile::tempdir().unwrap();
        drop(store::Store::open(dir.path()).unwrap());
        let (readers, threads) = Readers::start(dir.path()).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for _ in 0..2 * THREADS {
            let answer = readers.ask::<()>(|_| panic!("a mistake"));
            assert!(runtime.block_on(answer).is_err());
        }
        let answer = readers.ask(|reader| reader.read(|view| view.pending_count()));
        assert_eq!(runtime.block_on(answer), Ok(0));
        readers.close();
        join(threads);
    }
}
