//! Knows what is on its way to the disk, so that the application does not end before it is there.

use std::cell::{Cell, RefCell};

thread_local! {
    static OPEN: Cell<usize> = const { Cell::new(0) };
    static PROBLEM: RefCell<Option<String>> = const { RefCell::new(None) };
    static WAITING: RefCell<Vec<async_channel::Sender<()>>> = const { RefCell::new(Vec::new()) };
}

/// Something the user did is being saved, for as long as this exists.
///
/// Take it when the work begins and not when its future first runs, and keep it until the backend
/// has answered:
///
/// ```no_run
/// # fn reply() -> model::Reply<()> { unimplemented!() }
/// let saving = ui_kit::Saving::begin();
/// let reply = reply();
/// gtk::glib::spawn_future_local(async move {
///     match reply.await {
///         Ok(()) => saving.done(),
///         Err(error) => saving.failed(&error.to_string()),
///     }
/// });
/// ```
#[derive(Debug)]
#[must_use = "it stands for work that goes on"]
pub struct Saving(());

impl Saving {
    pub fn begin() -> Self {
        OPEN.set(OPEN.get() + 1);
        Self(())
    }

    /// It is safe now. The same as dropping it.
    pub fn done(self) {}

    /// It is not saved. The text says why.
    pub fn failed(self, why: &str) {
        PROBLEM.replace(Some(why.to_owned()));
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        OPEN.set(OPEN.get().saturating_sub(1));
        if OPEN.get() == 0 {
            for waiting in WAITING.take() {
                // Whoever waited may have given up.
                let _told = waiting.try_send(());
            }
        }
    }
}

/// Forgets what could not be saved until now, because the user was told. Call it before the last
/// words of a window are saved, and then await [`all_saved`].
pub fn forget_problems() {
    PROBLEM.take();
}

/// Waits until nothing is being saved any more. If something could not be saved, says why.
pub async fn all_saved() -> Result<(), String> {
    while OPEN.get() > 0 {
        let (sender, receiver) = async_channel::bounded(1);
        WAITING.with_borrow_mut(|waiting| waiting.push(sender));
        // An error means that the sender is gone, so look again.
        let _told = receiver.recv().await;
    }
    PROBLEM.take().map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;

    #[test]
    fn waits_for_everything_and_tells_what_failed() {
        let mut context = Context::from_waker(Waker::noop());
        let (first, second) = (Saving::begin(), Saving::begin());
        {
            let mut all = pin!(all_saved());
            assert!(all.as_mut().poll(&mut context).is_pending());
            first.done();
            assert!(all.as_mut().poll(&mut context).is_pending());
            second.failed("the disk is full");
            let told = all.as_mut().poll(&mut context);
            assert_eq!(told, Poll::Ready(Err("the disk is full".to_owned())));
        }
        let again = pin!(all_saved()).poll(&mut context);
        assert_eq!(again, Poll::Ready(Ok(())), "it was told once");

        Saving::begin().failed("earlier, and the user saw it");
        forget_problems();
        assert_eq!(pin!(all_saved()).poll(&mut context), Poll::Ready(Ok(())));
    }
}
