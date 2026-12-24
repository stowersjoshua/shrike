//! Lets agents read and change tasks over MCP, within the limits that the user sets.
//!
//! An agent, such as Claude Code, starts `shrike mcp`. That is [`bridge`]: it speaks MCP on its
//! standard input and output, and passes what the agent wants to the open application over a
//! socket. There a [`Host`] decides whether the agent may do that ([`Access`]), asks the user if
//! that is the rule ([`Question`]), and answers from the [`model::Backend`] that the views use.
//!
//! The application does this:
//!
//! ```no_run
//! # use std::sync::Arc;
//! # async fn on_the_main_context(backend: Arc<dyn model::Backend>, around: mcp::Surroundings)
//! # -> Result<(), Box<dyn std::error::Error>> {
//! let host = mcp::Host::new(backend, around);
//! host.load().await?;
//! if let Some(place) = mcp::socket(mcp::Data::Account) {
//!     host.listen(place)?;
//! }
//! // Show what comes from here, and answer it.
//! let questions = host.questions();
//! // Before the data is closed:
//! host.end().await;
//! # let _ = questions;
//! # Ok(())
//! # }
//! ```
//!
//! Nothing here waits on the calling thread, and nothing is asked of the network. The decisions are
//! in `docs/adr/2026-12-24-agents-come-in-through-the-open-application.md`.

mod access;
mod book;
pub mod bridge;
mod host;
mod listen;
mod protocol;
mod tools;
mod wire;

pub use access::{Access, Kind, Rule, USUAL_LIMIT};
pub use book::{Change, ChangeId, Client, ClientId, Key};
pub use host::{Host, Loaded, Question, Surroundings};
pub use wire::{Answer, Data, socket};
