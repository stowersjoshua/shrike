//! A fake Wrike for tests and for running the application without an account.
//!
//! ```
//! use std::time::Duration;
//! use api::{Reply, Request, request::TaskChange};
//! use sim::{Fault, Sim};
//!
//! let (mut wrike, ids) = Sim::small();
//! wrike.faults().next_write(Fault::AnswerLost);
//!
//! let change = TaskChange { title: Some("Sand and rinse".into()), ..Default::default() };
//! let answer = wrike.handle(&Request::UpdateTask { id: ids.sand.clone(), change });
//! assert!(answer.unwrap_err().outcome_unknown());
//! // The client was not told, but it happened, exactly once.
//! assert_eq!(wrike.log().values(&ids.sand, "title"), ["Sand and rinse"]);
//! ```
//!
//! - [`World`] holds the data: hand-written and small, or generated from a seed at any size.
//! - [`Sim::handle`] answers an [`api::Request`] as Wrike would. Time stands still between
//!   requests; only [`Sim::advance`] moves it.
//! - [`Sim::faults`] makes requests go wrong, by script or by chance.
//! - [`Sim::outside`] is another user who changes things between two requests.
//! - [`Sim::log`] tells what really happened on the server, whatever the client was told.
//! - [`Quirks`] holds every behavior of Wrike that nobody has confirmed.
//! - With the feature `http`, the module `http` and the program `sim` serve the same over HTTP.
//!
//! The same seed and the same calls give the same answers. Everything in a world is invented.
//!
//! What it does not do: move the dates of linked projects, forget old items in the recycle bin,
//! or delay anything but tasks and folders.

mod build;
mod calendar;
mod cascade;
mod fault;
mod generate;
#[cfg(feature = "http")]
pub mod http;
mod lag;
mod log;
mod outside;
mod quirks;
mod read;
mod rng;
mod server;
mod small;
mod table;
mod text;
mod words;
mod world;
mod write;

pub use fault::{Fault, Faults, Rates};
pub use generate::WorldSpec;
pub use log::{Call, Change, Effect, Entity, Entry, Log, What};
pub use outside::Outside;
pub use quirks::{Gone, LastParent, Quirks, RateLimit};
pub use read::attachment_number;
pub use rng::Rng;
pub use server::{Answer, Disk, Files, Sim};
pub use small::SmallWorld;
pub use world::{Access, World};

/// When invented worlds begin unless told otherwise: Monday, March 2, 2026, 08:00 UTC.
pub const START: jiff::Timestamp = jiff::Timestamp::constant(1_772_438_400, 0);
