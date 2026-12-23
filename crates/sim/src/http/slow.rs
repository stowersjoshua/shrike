//! Content that arrives bit by bit, as over a slow line.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use hyper::body::{Body, Bytes, Frame, SizeHint};
use tokio::time::{Sleep, sleep};

const PART: usize = 64 * 1024;

/// Pauses after every part. Its length is known from the beginning.
pub(super) struct Slow {
    rest: Bytes,
    pause: Duration,
    waiting: Option<Pin<Box<Sleep>>>,
}

impl Slow {
    pub fn new(content: Bytes, pause: Duration) -> Self {
        Self { rest: content, pause, waiting: None }
    }
}

impl Body for Slow {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let this = self.get_mut();
        if let Some(waiting) = &mut this.waiting {
            ready!(waiting.as_mut().poll(context));
        }
        if this.rest.is_empty() {
            return Poll::Ready(None);
        }
        let part = this.rest.split_to(PART.min(this.rest.len()));
        this.waiting = Some(Box::pin(sleep(this.pause)));
        Poll::Ready(Some(Ok(Frame::data(part))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.rest.len() as u64)
    }
}
