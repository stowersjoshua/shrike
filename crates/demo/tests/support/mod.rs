//! Helpers shared by the test files.

use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;

use async_channel::Receiver;
use model::{Event, Reply};

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits for a reply without an async runtime.
pub fn wait<T>(mut reply: Reply<T>) -> Result<T, model::BackendError> {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    loop {
        match reply.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Ready(result) => return result,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// Everything that has arrived so far.
pub fn drain(events: &Receiver<Event>) -> Vec<Event> {
    std::iter::from_fn(|| events.try_recv().ok()).collect()
}
