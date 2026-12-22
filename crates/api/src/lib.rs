//! Typed Wrike requests and responses, HTTP transport and error classes.
//!
//! This crate is the contract between everything that talks to Wrike or pretends to be it.
//!
//! - [`Request`] names one operation with typed parameters. It is plain data: a simulator can
//!   match on it without looking at URLs. Parameter types are in [`request`].
//! - [`Reply`] is what a request returns when it succeeds, [`NetError`] when it does not.
//! - [`wire`] holds the entities as Wrike sends them. They have the same names as the types in
//!   `model`, so refer to them as `wire::Task` and so on.
//!
//! Background: `docs/research/wrike-api.md`. Only documented endpoints are used.

#[macro_use]
mod macros;

mod error;
mod id;
mod reply;
pub mod request;
mod time;
pub mod wire;

pub use error::{ErrorCode, NetError};
pub use id::Id;
pub use reply::{Page, Reply};
pub use request::Request;
pub use time::{DateOrTime, DateRange, InstantRange, LocalRange};
