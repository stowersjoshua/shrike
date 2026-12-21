//! Shared vocabulary of the application.
//!
//! Everything here is plain data and pure functions: no I/O, no clock, no GTK. The user interface
//! and the data side only meet through the types in this crate and the [`Backend`] trait.
//!
//! Start with [`Task`] and [`Catalog`] (what is shown), [`Edit`] (what a user can change) and
//! [`Backend`] (how the two sides talk).

mod backend;
mod catalog;
mod edit;
mod ids;
mod schedule;
mod task;
mod view;

pub use backend::*;
pub use catalog::*;
pub use edit::*;
pub use ids::*;
pub use schedule::*;
pub use task::*;
pub use view::*;
