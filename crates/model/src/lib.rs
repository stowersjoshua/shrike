//! Shared vocabulary of the application.
//!
//! Everything here is plain data and pure functions: no I/O, no clock, no GTK. The user interface
//! and the data side only meet through the types in this crate and the [`Backend`] trait.
//!
//! Start with [`Task`] and [`Catalog`] (what is shown), [`Edit`] (what a user can change) and
//! [`Backend`] (how the two sides talk).
//!
//! The logic that views and backends share sits in modules: [`replay`] (what an edit does to a
//! task), [`query`] (filter, sort, group, arrange), [`calendar`] (working days, moving tasks),
//! [`limits`] (the dates Wrike accepts), [`dates_input`] (typed dates and durations),
//! [`fields_input`] (typed numbers and times) and [`search`] (ranking titles in the palette).
//! None of it reads a clock: today and the time zone are always parameters.
//!
//! With the feature `conformance` there is also a test suite that every [`Backend`] has to pass.

mod backend;
pub mod calendar;
mod catalog;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod dates_input;
mod edit;
pub mod fields_input;
mod id_map;
mod ids;
pub mod limits;
pub mod query;
pub mod replay;
mod schedule;
pub mod search;
mod snapshot;
mod task;
mod text;
mod view;

pub use backend::*;
pub use catalog::*;
pub use edit::*;
pub use ids::*;
pub use schedule::*;
pub use snapshot::*;
pub use task::*;
pub use view::*;
