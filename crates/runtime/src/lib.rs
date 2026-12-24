//! The real Backend: threads, HTTP, timers, secrets and wiring.
//!
//! The application does this:
//!
//! ```no_run
//! use runtime::{Settings, Start};
//!
//! # async fn on_the_main_context() -> Result<(), runtime::AccountError> {
//! let settings = Settings::from_env()?;
//! runtime::start_logging(&settings)?;
//! match runtime::start(settings).await? {
//!     Start::AlreadyRunning => { /* raise the other window, and end */ }
//!     Start::SignedOut(accounts) => {
//!         // Ask for these. An error says what to do about it.
//!         let (host, token) = ("www.wrike.com".to_owned(), "…".to_owned());
//!         let backend = accounts.connect(host, token).await?;
//!         // Show the window with `backend`, which is a `model::Backend`.
//! #       let _ = backend;
//!     }
//!     Start::Ready(accounts, backend) => {
//!         // Before signing out, warn about edits that would be lost.
//!         if backend.unsent() == 0 {
//!             accounts.sign_out().await?;
//!         }
//!         // Before the application ends.
//!         accounts.close().await?;
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! If [`start`] gives an error, show the reason and offer to try again. If the data is
//! [`AccountError::Damaged`], [`AccountError::Newer`] or [`AccountError::Missing`], that may not help.
//! Then [`set_aside`] keeps it in another place and begins anew, and [`sign_out_and_set_aside`]
//! signs out.
//!
//! Nothing here waits on the calling thread. Every answer is a future that works on any executor,
//! also on the GTK main context.
//!
//! # Threads
//!
//! - `writer` owns the [`store::Store`] and the sync engine. The user's edits go first.
//! - `reader-0` to `reader-2` answer views, so that these never wait for a write or the network.
//! - `network` runs the HTTP client, the message buses and file work.
//!
//! If the writer or the engine panics, both start again from what is on disk, and the status says
//! so. Edits are on disk before their answer arrives.
//!
//! # Trying it without an account
//!
//! `SHRIKE_SIM=http://127.0.0.1:8765` uses the simulator (`cargo run -p sim --features http`)
//! and needs no keyring. See [`Settings::from_env`].

mod account;
mod answer;
mod backend;
mod carrier;
mod clock;
mod disk;
mod engine;
mod error;
mod files;
mod gather;
mod logging;
mod queue;
mod readers;
mod releases;
mod rescue;
mod secrets;
mod settings;
mod shared;
mod signals;
mod snapshots;
#[cfg(test)]
mod tests;
mod working;
mod writer;

pub use account::{Account, Accounts, Start, start};
pub use answer::Later;
pub use backend::LocalBackend;
pub use error::AccountError;
pub use logging::start_logging;
pub use rescue::{set_aside, sign_out_and_set_aside};
pub use settings::{Bus, Settings};
