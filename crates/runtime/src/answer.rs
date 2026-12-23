//! Answers that arrive later.

use std::pin::Pin;

use async_channel::Sender;
use model::{BackendError, Reply};

use crate::AccountError;

/// An answer about the account that arrives later. Like [`Reply`], it can be awaited anywhere.
pub type Later<T> = Pin<Box<dyn Future<Output = Result<T, AccountError>> + Send + 'static>>;

/// What a caller hears when the thread that worked for them stopped.
const GONE: &str = "it is closed or had a problem; your saved edits are safe, try again";

pub(crate) struct Answer<T, E>(Sender<Result<T, E>>);

impl<T, E> Answer<T, E> {
    /// The caller may have lost interest, which is fine.
    pub(crate) fn give(self, result: Result<T, E>) {
        let _ = self.0.try_send(result);
    }

    /// Waits until the caller has lost interest.
    pub(crate) async fn is_unwanted(&self) {
        self.0.closed().await;
    }
}

pub(crate) fn gone() -> BackendError {
    BackendError::Storage(GONE.to_owned())
}

/// An answer for one of the backend's methods.
pub(crate) fn reply<T: Send + 'static>() -> (Answer<T, BackendError>, Reply<T>) {
    let (sender, receiver) = async_channel::bounded(1);
    let none = |_| Err(gone());
    (Answer(sender), Box::pin(async move { receiver.recv().await.unwrap_or_else(none) }))
}

pub(crate) fn later<T: Send + 'static>() -> (Answer<T, AccountError>, Later<T>) {
    let (sender, receiver) = async_channel::bounded(1);
    let gone = |_| Err(AccountError::Storage(GONE.to_owned()));
    (Answer(sender), Box::pin(async move { receiver.recv().await.unwrap_or_else(gone) }))
}
