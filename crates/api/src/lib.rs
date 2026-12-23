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
//! [`Request::to_http`] and [`Request::read_response`] translate to and from HTTP without any I/O.
//! With the cargo feature `http`, `Client` sends requests for real.
//!
//! Background: `docs/research/wrike-api.md`. Only documented endpoints are used.
//! `Releases` is apart from all that: it asks GitHub for new versions of the application.

#[macro_use]
mod macros;

#[cfg(feature = "http")]
mod client;
mod error;
pub mod http;
mod id;
mod params;
#[cfg(feature = "http")]
mod releases;
mod reply;
pub mod request;
mod response;
mod time;
pub mod wire;

#[cfg(feature = "http")]
pub use client::{Client, Host, Progress, SetupError, Timeouts, Token};
pub use error::{ErrorCode, NetError};
pub use id::Id;
#[cfg(feature = "http")]
pub use releases::{Release, Releases};
pub use reply::{Page, Reply};
pub use request::Request;
pub use response::HttpResponse;
pub use time::{DateOrTime, DateRange, InstantRange, LocalRange};
